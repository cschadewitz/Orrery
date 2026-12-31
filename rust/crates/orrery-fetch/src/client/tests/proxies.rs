//! Requests through a proxy, with what Node 24.21 sent to it and to the host.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::LazyLock;

use pretty_assertions::assert_eq;
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, copy_bidirectional};
use tokio::net::TcpStream;
use tokio_rustls::TlsAcceptor;

use super::*;

const ON: (&str, &str) = ("NODE_USE_ENV_PROXY", "1");

/// The certificate of every server here, and its key.
static IDENTITY: LazyLock<(CertificateDer<'static>, Vec<u8>)> = LazyLock::new(|| {
    let names = ["api.example.test", "localhost"].map(str::to_owned);
    let made = rcgen::generate_simple_self_signed(names).unwrap();
    (made.cert.der().clone(), made.signing_key.serialize_der())
});

fn trusted() -> &'static Trusted {
    static TRUSTED: LazyLock<Trusted> = LazyLock::new(|| Trusted::only(vec![IDENTITY.0.clone()]));
    &TRUSTED
}

fn tls() -> TlsAcceptor {
    #[allow(deprecated, reason = "the workspace is on ring; its successor needs a C toolchain")]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let (certificate, key) = &*IDENTITY;
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate.clone()], PrivateKeyDer::try_from(key.clone()).unwrap())
        .unwrap();
    Arc::new(config).into()
}

/// A client in an environment with these variables, that trusts the certificate above.
fn client(variables: &[(&str, &str)]) -> HttpFetch {
    let proxies = Proxies::asked(|name| {
        let found = variables.iter().find(|(variable, _)| *variable == name);
        found.map(|(_, value)| (*value).to_owned())
    });
    HttpFetch::with(proxies, trusted)
}

trait Socket: AsyncRead + AsyncWrite + Unpin {}
impl<T: AsyncRead + AsyncWrite + Unpin> Socket for T {}

/// A proxy that takes every host for one of its own two, and all that it and they were sent.
struct Lab {
    /// Where it takes `CONNECT`, over TCP and over TLS, and where it speaks SOCKS.
    tunnel: u16,
    secure: u16,
    socks: u16,
    seen: Rc<RefCell<Vec<String>>>,
}

async fn listen() -> (TcpListener, u16) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    (listener, port)
}

/// The host itself: it speaks TLS on port 443 and none elsewhere, and answers `ok`.
async fn host(socket: Box<dyn Socket>, port: u16, seen: Rc<RefCell<Vec<String>>>) {
    let mut socket: Box<dyn Socket> = if port == 443 {
        Box::new(tls().accept(socket).await.unwrap())
    } else {
        socket
    };
    while let Some(request) = read_request(&mut socket).await {
        let head = request.split("\r\n\r\n").next().unwrap();
        let shown = head.lines().filter(|line| {
            let line = line.to_ascii_lowercase();
            line.contains(" http/1.1") || line.starts_with("host") || line.contains("proxy")
        });
        let shown = shown.collect::<Vec<_>>().join(" | ");
        seen.borrow_mut().push(format!("host: {shown}"));
        socket.write_all(&answer(200, "", "ok")).await.unwrap();
    }
}

/// The other end is the host on `port`.
async fn join(mut socket: Box<dyn Socket>, port: u16, seen: Rc<RefCell<Vec<String>>>) {
    let (mut here, there) = tokio::io::duplex(64 * 1024);
    tokio::task::spawn_local(host(Box::new(there), port, seen));
    let _ = copy_bidirectional(&mut socket, &mut here).await;
}

async fn tunnel(mut socket: Box<dyn Socket>, status: &str, seen: Rc<RefCell<Vec<String>>>) {
    let asked = read_request(&mut socket).await.unwrap();
    let mut lines: Vec<_> = asked.trim_end().lines().collect();
    lines[1..].sort_unstable();
    seen.borrow_mut().push(lines.join(" | "));
    let answer = format!("HTTP/1.1 {status}\r\n\r\n");
    socket.write_all(answer.as_bytes()).await.unwrap();
    if status.starts_with("200") {
        let target = asked.split(' ').nth(1).unwrap();
        let port = target.rsplit_once(':').unwrap().1.parse().unwrap();
        join(socket, port, seen).await;
    }
}

async fn socks(mut socket: TcpStream, seen: Rc<RefCell<Vec<String>>>) {
    let mut bytes = vec![0; 512];
    let mut take = async |socket: &mut TcpStream| {
        let length = socket.read(&mut bytes).await.unwrap();
        bytes[..length].to_vec()
    };
    let greeting = take(&mut socket).await;
    if greeting[2..].contains(&2) {
        socket.write_all(&[5, 2]).await.unwrap();
        let login = take(&mut socket).await;
        seen.borrow_mut().push(format!("login {}", login.escape_ascii()));
        socket.write_all(&[1, 0]).await.unwrap();
    } else {
        socket.write_all(&[5, 0]).await.unwrap();
    }
    let asked = take(&mut socket).await;
    seen.borrow_mut().push(format!("socks {}", asked.escape_ascii()));
    let port = u16::from_be_bytes(*asked.last_chunk().unwrap());
    socket.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();
    join(Box::new(socket), port, seen).await;
}

/// `status` is what `CONNECT` is answered with.
async fn lab(status: &'static str) -> Lab {
    let ((plain, tunnel_port), (secure, secure_port), (socks_at, socks_port)) =
        (listen().await, listen().await, listen().await);
    let seen = Rc::<RefCell<Vec<String>>>::default();
    let lab = Lab {
        tunnel: tunnel_port,
        secure: secure_port,
        socks: socks_port,
        seen: seen.clone(),
    };
    tokio::task::spawn_local(async move {
        loop {
            let seen = seen.clone();
            tokio::select! {
                Ok((socket, _)) = plain.accept() => {
                    tokio::task::spawn_local(tunnel(Box::new(socket), status, seen));
                }
                Ok((socket, _)) = secure.accept() => {
                    tokio::task::spawn_local(async move {
                        let socket = tls().accept(socket).await.unwrap();
                        tunnel(Box::new(socket), status, seen).await;
                    });
                }
                Ok((socket, _)) = socks_at.accept() => {
                    tokio::task::spawn_local(socks(socket, seen));
                }
            }
        }
    });
    lab
}

/// What became of a request, and what the proxy and the host saw of it.
async fn ask(fetch: &HttpFetch, lab: &Lab, url: &str) -> (String, Vec<String>) {
    let answer = fetch.fetch(Request::get(Url::parse(url).unwrap())).await;
    let said = match answer {
        Ok(answer) => answer.text().await.unwrap(),
        Err(error) => fetch_error(&error).to_string(),
    };
    (said, lab.seen.take())
}

fn saw(lines: &[&str]) -> (String, Vec<String>) {
    ("ok".to_owned(), lines.iter().map(|line| (*line).to_owned()).collect())
}

#[tokio::test]
async fn asks_a_proxy_for_a_tunnel_to_every_host_and_tells_the_login_to_it_alone() {
    local(async {
        let lab = lab("200 OK").await;
        for named in [
            format!("http://us%40er:p%3Aw@127.0.0.1:{}", lab.tunnel),
            format!("https://us%40er:p%3Aw@localhost:{}", lab.secure),
        ] {
            let fetch = client(&[ON, ("HTTP_PROXY", &named)]);
            for (url, target, host) in [
                ("http://api.example.test/x?y", "api.example.test:80", "api.example.test"),
                (
                    "https://api.example.test/x?y",
                    "api.example.test:443",
                    "api.example.test",
                ),
                (
                    "http://api.example.test:8080/x?y",
                    "api.example.test:8080",
                    "api.example.test:8080",
                ),
            ] {
                let connect = format!(
                    "CONNECT {target} HTTP/1.1 | Host: {target} | proxy-authorization: Basic dXNAZXI6cDp3 | \
                     proxy-connection: keep-alive"
                );
                let request = format!("host: GET /x?y HTTP/1.1 | host: {host}");
                assert_eq!(ask(&fetch, &lab, url).await, saw(&[&connect, &request]));
                // The tunnel is kept, as any other connection.
                assert_eq!(ask(&fetch, &lab, url).await, saw(&[&request]));
            }
        }
    })
    .await;
}

#[tokio::test]
async fn speaks_socks_and_leaves_names_to_the_proxy() {
    local(async {
        let lab = lab("").await;
        let named = format!("socks5://us%40er:pw@127.0.0.1:{}", lab.socks);
        let fetch = client(&[ON, ("HTTPS_PROXY", &named)]);
        let request = "host: GET / HTTP/1.1 | host: api.example.test";
        assert_eq!(
            ask(&fetch, &lab, "https://api.example.test/").await,
            saw(&[
                "login \\x01\\x05us@er\\x02pw",
                "socks \\x05\\x01\\x00\\x03\\x10api.example.test\\x01\\xbb",
                request,
            ])
        );
        let named = format!("socks://127.0.0.1:{}", lab.socks);
        let fetch = client(&[ON, ("HTTP_PROXY", &named)]);
        assert_eq!(
            ask(&fetch, &lab, "http://api.example.test/").await,
            saw(&["socks \\x05\\x01\\x00\\x03\\x10api.example.test\\x00P", request])
        );
    })
    .await;
}

/// The host is on this machine and would answer at once.
#[tokio::test]
async fn never_goes_past_a_proxy_that_refuses_or_is_down_or_makes_no_sense() {
    for (status, named) in [
        ("407 Auth", "http://127.0.0.1:PROXY"),
        ("502 Bad", "http://127.0.0.1:PROXY"),
        ("201 Created", "http://127.0.0.1:PROXY"),
        ("", "http://127.0.0.1:DOWN"),
        ("", "127.0.0.1:PROXY"),
        ("200 OK", "ftp://127.0.0.1:PROXY"),
    ] {
        local(async {
            let server = serve(vec![answer(200, "", "ok")]).await;
            let lab = lab(status).await;
            let down = listen().await.1;
            let named = named
                .replace("PROXY", &lab.tunnel.to_string())
                .replace("DOWN", &down.to_string());
            let fetch = client(&[ON, ("HTTP_PROXY", &named)]);
            assert_eq!(
                ask(&fetch, &lab, server.url.as_str()).await.0,
                "fetch failed",
                "{status} {named}"
            );
            assert_eq!(server.connections.get(), 0);
        })
        .await;
    }
}

#[tokio::test]
async fn goes_straight_to_a_host_that_is_left_out_and_where_nothing_asks_for_a_proxy() {
    local(async {
        let server = serve(vec![answer(200, "", "ok"); 3]).await;
        let lab = lab("502 Bad").await;
        let named = format!("http://127.0.0.1:{}", lab.tunnel);
        for variables in [
            &[ON, ("HTTP_PROXY", &named), ("NO_PROXY", "127.0.0.1")][..],
            &[("HTTP_PROXY", &named)],
        ] {
            assert_eq!(ask(&client(variables), &lab, server.url.as_str()).await, saw(&[]));
        }
        // `node:https` with `agent: false` never asks a proxy.
        let exact = Request::get(server.url.clone()).exact_headers();
        let fetch = client(&[ON, ("HTTP_PROXY", &named)]);
        assert_eq!(fetch.fetch(exact).await.unwrap().text().await.unwrap(), "ok");
        assert_eq!(lab.seen.borrow().len(), 0);
    })
    .await;
}
