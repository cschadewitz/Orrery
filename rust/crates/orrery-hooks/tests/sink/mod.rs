//! A server on this host that `http` hooks post to, and the secrets their headers name.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use orrery_base::json;
use orrery_hooks::hook_runner::{HookSecretUse, HookSecrets};
use orrery_model::hooks::SecretRef;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

/// Synthetic: no real credential.
pub const CANARY: &str = "SYNTHETIC-CANARY-HOOK1942-q7uL2iO9lX4uK8oW";
pub const SIGNING: &str = "signing-key-for-tests-only";

#[derive(Debug)]
pub struct Received {
    pub line: String,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

/// A sink on 127.0.0.1 that records each request and answers with what `answer` writes.
pub struct Sink {
    pub received: Rc<RefCell<Vec<Received>>>,
    pub connections: Rc<Cell<usize>>,
    pub port: u16,
    pub url: String,
}

/// What a sink writes back, given how many requests it has had. Nothing: it never answers.
pub type Answer = Rc<dyn Fn() -> Option<Vec<u8>>>;

async fn read_request(socket: &mut (impl AsyncRead + Unpin)) -> Option<Received> {
    let mut bytes = Vec::new();
    let end = loop {
        if let Some(end) = bytes.windows(4).position(|four| four == b"\r\n\r\n") {
            break end;
        }
        if socket.read_buf(&mut bytes).await.ok()? == 0 {
            return None;
        }
    };
    let head = String::from_utf8(bytes[..end].to_vec()).unwrap();
    let mut lines = head.split("\r\n");
    let line = lines.next().unwrap().to_owned();
    let headers: BTreeMap<String, String> = lines
        .map(|line| {
            let (name, value) = line.split_once(": ").unwrap();
            (name.to_lowercase(), value.to_owned())
        })
        .collect();
    let length: usize = headers["content-length"].parse().unwrap();
    let mut body = bytes[end + 4..].to_vec();
    while body.len() < length {
        assert_ne!(socket.read_buf(&mut body).await.unwrap(), 0);
    }
    Some(Received { line, headers, body })
}

async fn serve(mut socket: impl AsyncRead + AsyncWrite + Unpin, received: Rc<RefCell<Vec<Received>>>, answer: Answer) {
    let Some(request) = read_request(&mut socket).await else {
        return;
    };
    received.borrow_mut().push(request);
    match answer() {
        Some(bytes) => {
            // A runner that has read enough closes the connection.
            let _ = socket.write_all(&bytes).await;
            let _ = socket.shutdown().await;
        }
        None => std::future::pending().await,
    }
}

impl Sink {
    pub async fn new(answer: Answer) -> Self {
        Self::with(answer, None).await
    }

    pub async fn with(answer: Answer, tls: Option<TlsAcceptor>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let scheme = if tls.is_some() { "https" } else { "http" };
        let sink = Sink {
            received: Rc::default(),
            connections: Rc::default(),
            port,
            url: format!("{scheme}://127.0.0.1:{port}/hook"),
        };
        let (received, connections) = (sink.received.clone(), sink.connections.clone());
        orrery_base::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                connections.set(connections.get() + 1);
                let (received, answer, tls) = (received.clone(), answer.clone(), tls.clone());
                orrery_base::spawn(async move {
                    match tls {
                        None => serve(socket, received, answer).await,
                        Some(tls) => {
                            if let Ok(socket) = tls.accept(socket).await {
                                serve(socket, received, answer).await;
                            }
                        }
                    }
                });
            }
        });
        sink
    }

    pub fn count(&self) -> usize {
        self.received.borrow().len()
    }

    pub fn header(&self, name: &str) -> Option<String> {
        self.received.borrow()[0].headers.get(name).cloned()
    }
}

pub fn answer(status: u16, body: &str) -> Answer {
    let body = body.to_owned();
    Rc::new(move || {
        let length = match status {
            204 => String::new(),
            _ => format!("content-length: {}\r\n", body.len()),
        };
        Some(format!("HTTP/1.1 {status} X\r\ncontent-type: application/json\r\n{length}\r\n{body}").into_bytes())
    })
}

pub fn secrets() -> (HookSecrets, Rc<RefCell<Vec<HookSecretUse>>>) {
    let asked = Rc::new(RefCell::new(Vec::new()));
    let uses = asked.clone();
    let catalog = json!({
        "tok": { "host": "local", "provider": "env", "name": "HOOK_TOKEN" },
        "sign": { "host": "local", "provider": "env", "name": "HOOK_SIGNING" },
    });
    let secrets = HookSecrets {
        catalog: orrery_js::json::from_value(catalog).unwrap(),
        host_id: "local".to_owned(),
        authorize: Rc::new(move |asked| {
            uses.borrow_mut().extend(asked);
            Box::pin(async { Ok(()) })
        }),
        read: Some(Rc::new(|id, _, _| {
            let value = if id == "tok" { CANARY } else { SIGNING };
            Box::pin(async move { Ok(value.to_owned()) })
        })),
    };
    (secrets, asked)
}

pub fn secret(id: &str) -> SecretRef {
    SecretRef { secret: id.to_owned() }
}
