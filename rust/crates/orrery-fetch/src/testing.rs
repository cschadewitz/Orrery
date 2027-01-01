//! A server that gives the answers a test writes down, byte for byte.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

/// It answers each request, in order, with one of its answers, over as many connections as are made. One
/// with `connection: close` in it, in whatever place, is the last on its connection, and an empty one is
/// no answer but the end.
pub struct Server {
    pub url: Url,
    pub requests: Rc<RefCell<Vec<String>>>,
    pub connections: Rc<Cell<usize>>,
}

pub async fn read_request(socket: &mut (impl AsyncRead + Unpin)) -> Option<String> {
    let mut bytes = Vec::new();
    loop {
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if let Some(end) = text.find("\r\n\r\n") {
            let length = text
                .to_ascii_lowercase()
                .split("content-length: ")
                .nth(1)
                .and_then(|rest| rest.split("\r\n").next()?.parse().ok())
                .unwrap_or(0);
            if bytes.len() >= end + 4 + length {
                return Some(text);
            }
        }
        if socket.read_buf(&mut bytes).await.ok()? == 0 {
            return None;
        }
    }
}

pub async fn serve<A: Into<Vec<u8>>>(answers: Vec<A>) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server = Server {
        url: Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap(),
        requests: Rc::default(),
        connections: Rc::default(),
    };
    let (requests, connections) = (server.requests.clone(), server.connections.clone());
    let answers: Vec<Vec<u8>> = answers.into_iter().map(Into::into).collect();
    let answers = Rc::new(RefCell::new(answers.into_iter()));
    tokio::task::spawn_local(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            connections.set(connections.get() + 1);
            let (requests, answers) = (requests.clone(), answers.clone());
            tokio::task::spawn_local(async move {
                while let Some(request) = read_request(&mut socket).await {
                    requests.borrow_mut().push(request);
                    let answer = answers.borrow_mut().next().unwrap_or_default();
                    if answer.is_empty() || socket.write_all(&answer).await.is_err() {
                        return;
                    }
                    if String::from_utf8_lossy(&answer).contains("connection: close") {
                        return;
                    }
                }
            });
        }
    });
    server
}

/// An answer with these header lines, and a `content-length`.
pub fn answer(status: u16, headers: &str, body: impl AsRef<[u8]>) -> Vec<u8> {
    let body = body.as_ref();
    let head = format!("HTTP/1.1 {status} X\r\n{headers}content-length: {}\r\n\r\n", body.len());
    [head.as_bytes(), body].concat()
}

pub async fn local<T>(work: impl Future<Output = T>) -> T {
    tokio::task::LocalSet::new().run_until(work).await
}
