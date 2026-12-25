//! The fake GitHub on a port, for a client in another process.

use std::convert::Infallible;
use std::io;
use std::rc::{Rc, Weak};

use bytes::Bytes;
use http_body_util::{BodyExt as _, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use orrery_fetch::{Headers, Url};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{JoinHandle, JoinSet};

use super::answers::Asked;
use super::{FakeGitHub, URL};

/// The listener and its connections, which end with this value.
pub(super) struct Served {
    port: u16,
    task: JoinHandle<Infallible>,
}

impl Drop for Served {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeGitHub {
    /// The API's base URL, with no trailing slash.
    pub fn url(&self) -> String {
        let port = self.served.borrow().as_ref().map(|served| served.port);
        port.map_or_else(|| URL.to_owned(), |port| format!("http://127.0.0.1:{port}"))
    }

    /// Listen on a free port of `127.0.0.1` as well, until `close`. The answer is the new `url`, which
    /// is also the one that links and redirects name from now on.
    pub async fn serve(self: &Rc<Self>) -> String {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::task::spawn_local(accept(listener, Rc::downgrade(self)));
        *self.served.borrow_mut() = Some(Served { port, task });
        self.url()
    }

    /// Stop listening and end every connection. A client in this process is still answered.
    pub fn close(&self) {
        self.served.take();
    }
}

async fn accept(listener: TcpListener, fake: Weak<FakeGitHub>) -> Infallible {
    let mut connections = JoinSet::new();
    loop {
        // A connection that failed before it was accepted is its client's problem.
        if let Ok((stream, _)) = listener.accept().await {
            connections.spawn_local(connection(stream, fake.clone()));
        }
        while connections.try_join_next().is_some() {}
    }
}

async fn connection(stream: TcpStream, fake: Weak<FakeGitHub>) {
    let service = service_fn(|request| answer(request, &fake));
    // An error is a client that went away, or a reset the test asked for.
    let _ = hyper::server::conn::http1::Builder::new()
        .serve_connection(TokioIo::new(stream), service)
        .await;
}

/// An error closes the connection without an answer.
async fn answer(request: Request<Incoming>, fake: &Weak<FakeGitHub>) -> io::Result<Response<Full<Bytes>>> {
    let (parts, body) = request.into_parts();
    let body = body.collect().await.map_err(io::Error::other)?.to_bytes();
    let fake = fake.upgrade().ok_or(io::ErrorKind::ConnectionReset)?;
    let target = parts.uri.path_and_query().map_or("/", |target| target.as_str());
    let headers: Headers = parts
        .headers
        .iter()
        .map(|(name, value)| (name.as_str(), String::from_utf8_lossy(value.as_bytes())))
        .collect();
    let asked = Asked {
        method: parts.method.as_str(),
        url: &Url::parse(&format!("{}{target}", fake.url())).map_err(io::Error::other)?,
        headers: &headers,
        body: &body,
    };
    let answer = fake.respond(&asked).ok_or(io::ErrorKind::ConnectionReset)?;
    let mut response = Response::builder().status(answer.status);
    for (name, value) in &answer.headers {
        response = response.header(*name, value);
    }
    let text = Full::new(Bytes::from(answer.text()));
    response.body(text).map_err(io::Error::other)
}
