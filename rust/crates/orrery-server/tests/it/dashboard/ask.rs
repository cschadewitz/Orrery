//! One request to a listener of a running daemon: a page's, or whatever a test makes of it.

use std::time::Duration;

use http::Method;
use orrery_base::json;
use orrery_dashboard::dashboard::headers::DASHBOARD_HEADERS;
use orrery_dashboard::dashboard::options::DashboardListener::{self, Main, TailnetIngress};
use orrery_js::json::stringify;
use orrery_server::DaemonHandle;
use pretty_assertions::assert_eq;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::dashboard::SESSION;
use crate::support::{Answered, fetch_over};

/// The tailnet HTTPS name a dashboard on the ingress is configured with (#2006).
pub const INGRESS_ORIGIN: &str = "https://daemon.example.ts.net";
pub const INGRESS_HOST: &str = "daemon.example.ts.net";
/// Both listeners a browser reaches but the local network's, and which of them this system has.
pub const BOTH: &[DashboardListener] = &[Main, TailnetIngress];
pub const LINUX: bool = cfg!(target_os = "linux");

/// One request. On the ingress it says what `tailscale serve` says in front of a Unix socket.
pub struct Ask {
    pub to: DashboardListener,
    pub method: Method,
    pub path: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: String,
}

impl Ask {
    pub fn new(to: DashboardListener, method: Method, path: &str) -> Self {
        let relayed: &[_] = match to {
            TailnetIngress => &[
                ("host", "localhost"),
                ("x-forwarded-proto", "https"),
                ("x-forwarded-host", INGRESS_HOST),
                ("x-forwarded-for", "100.64.0.7"),
            ],
            _ => &[],
        };
        Ask {
            to,
            method,
            path: path.to_owned(),
            headers: relayed
                .iter()
                .map(|(name, value)| (*name, (*value).to_owned()))
                .collect(),
            body: String::new(),
        }
    }

    pub fn get(to: DashboardListener, path: &str) -> Self {
        Ask::new(to, Method::GET, path)
    }

    /// What a page of the listener's own origin sends.
    pub fn page(daemon: &DaemonHandle, to: DashboardListener, method: Method, path: &str) -> Self {
        let origin = if to == Main { &daemon.url } else { INGRESS_ORIGIN };
        Ask::new(to, method, path)
            .with("origin", origin)
            .with("x-orrery-dashboard", "1")
            .with("content-type", "application/json")
            .with("sec-fetch-site", "same-origin")
    }

    pub fn sign_in(daemon: &DaemonHandle, to: DashboardListener, token: &str) -> Self {
        let credential = json!({ "credential": token });
        Ask::page(daemon, to, Method::POST, SESSION).body(&stringify(&credential))
    }

    /// A WebSocket handshake.
    pub fn upgrade(path: &str) -> Self {
        Ask::get(Main, path)
            .with("connection", "Upgrade")
            .with("upgrade", "websocket")
            .with("sec-websocket-version", "13")
            .with("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
    }

    pub fn with(mut self, name: &'static str, value: &str) -> Self {
        self = self.without(name);
        self.headers.push((name, value.to_owned()));
        self
    }

    pub fn without(mut self, name: &str) -> Self {
        self.headers.retain(|(held, _)| *held != name);
        self
    }

    pub fn body(mut self, body: &str) -> Self {
        self.body = body.to_owned();
        self
    }

    pub fn addressed(self, daemon: &DaemonHandle) -> Self {
        if self.headers.iter().any(|(name, _)| *name == "host") {
            return self;
        }
        self.with("host", &format!("127.0.0.1:{}", daemon.port))
    }

    pub async fn send(self, daemon: &DaemonHandle) -> Answered {
        let Ask {
            to,
            method,
            path,
            headers,
            body,
        } = self.addressed(daemon);
        let headers: Vec<_> = headers.iter().map(|(name, value)| (*name, value.as_str())).collect();
        #[cfg(target_os = "linux")]
        if to == TailnetIngress {
            let socket = daemon.ingress_socket.as_ref().unwrap();
            let stream = tokio::net::UnixStream::connect(socket).await.unwrap();
            return fetch_over(stream, method, &path, &headers, &body).await;
        }
        assert_eq!(to, Main);
        let stream = TcpStream::connect(("127.0.0.1", daemon.port)).await.unwrap();
        fetch_over(stream, method, &path, &headers, &body).await
    }

    /// The connection to the main listener that this was written to, with nothing read of the answer.
    pub async fn written(self, daemon: &DaemonHandle) -> TcpStream {
        let Ask {
            method,
            path,
            headers,
            body,
            ..
        } = self.addressed(daemon);
        let mut text = format!("{method} {path} HTTP/1.1\r\n");
        for (name, value) in headers {
            text.push_str(&format!("{name}: {value}\r\n"));
        }
        text.push_str(&format!("\r\n{body}"));
        let mut stream = TcpStream::connect(("127.0.0.1", daemon.port)).await.unwrap();
        stream.write_all(text.as_bytes()).await.unwrap();
        stream
    }

    /// Everything the main listener writes until it closes the connection, the body as it stands.
    pub async fn until_closed(self, daemon: &DaemonHandle) -> String {
        let mut stream = self.written(daemon).await;
        let mut answered = String::new();
        let read = stream.read_to_string(&mut answered);
        let ended = tokio::time::timeout(Duration::from_secs(10), read).await;
        ended.expect("the connection to end").unwrap();
        answered
    }
}

/// The session cookie an answer sets, as a browser sends it back.
pub fn cookie_of(answer: &Answered) -> String {
    let set = answer.headers["set-cookie"].to_str().unwrap();
    set.split(';').next().unwrap().to_owned()
}

/// The answer is the dashboard's: a route's, or its gate's.
#[track_caller]
pub fn assert_policy(answer: &Answered, status: u16, what: &str) {
    assert_eq!(answer.status, status, "{what}");
    for (name, value) in DASHBOARD_HEADERS {
        if name != "cache-control" {
            assert_eq!(answer.headers[name], value, "{what}: {name}");
        }
    }
    let mut names = answer.headers.keys();
    assert!(!names.any(|name| name.as_str().starts_with("access-control-")));
}

/// A directory of this user's alone, which the ingress socket needs.
pub fn private_dir() -> TempDir {
    let mut dir = tempfile::Builder::new();
    #[cfg(unix)]
    dir.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
    dir.prefix("orrery-pages-").tempdir().unwrap()
}
