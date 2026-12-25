//! A client, and daemons to point it at.

use std::rc::Rc;

use bytes::Bytes;
use http::{HeaderMap, Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper_util::rt::TokioIo;
use orrery_auth::DaemonAuthOptions;
use orrery_auth::transport::LoopbackAuthOptions;
use orrery_base::{Json, json};
use orrery_protocol::{DaemonCapability, PROTOCOL_VERSION};
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, start_daemon};

/// Runs a test the way the daemon runs everything: on one thread, inside a `LocalSet`.
pub fn run<T>(test: impl Future<Output = T>) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    tokio::task::LocalSet::new().block_on(&runtime, test)
}

pub struct Answered {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl Answered {
    pub fn json(&self) -> Json {
        orrery_js::json::parse_slice(&self.body).unwrap()
    }
}

/// One request on a connection of its own.
pub async fn fetch(
    daemon: &DaemonHandle,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Answered {
    let stream = tokio::net::TcpStream::connect((daemon.host.as_str(), daemon.port))
        .await
        .unwrap();
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .unwrap();
    tokio::task::spawn_local(connection);
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("host", format!("{}:{}", daemon.host, daemon.port));
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = sender
        .send_request(request.body(Full::new(Bytes::from(body.to_owned()))).unwrap())
        .await
        .unwrap();
    let (head, body) = response.into_parts();
    Answered {
        status: head.status,
        headers: head.headers,
        body: body.collect().await.unwrap().to_bytes(),
    }
}

pub async fn get(daemon: &DaemonHandle, path: &str) -> Answered {
    fetch(daemon, Method::GET, path, &[], "").await
}

/// `POST /rpc` with one envelope, and the envelope it answers.
pub async fn rpc(daemon: &DaemonHandle, envelope: &Json) -> Json {
    let answered = fetch(daemon, Method::POST, "/rpc", &[], &orrery_js::json::stringify(envelope)).await;
    assert_eq!(answered.status, 200);
    answered.json()
}

pub fn request(id: impl Into<Json>, method: &str, params: Json) -> Json {
    json!({ "kind": "request", "id": id.into(), "method": method, "params": params })
}

pub fn hello(id: impl Into<Json>) -> Json {
    request(id, "hello", json!({ "client": "test/1", "protocol": PROTOCOL_VERSION }))
}

pub fn loopback() -> DaemonAuthOptions {
    DaemonAuthOptions::LoopbackUnauthenticated(LoopbackAuthOptions::default())
}

pub fn sources() -> MethodSources {
    MethodSources::new("0.1.0-test", vec![DaemonCapability::RunsRead])
}

/// A daemon without a store, on loopback without authentication.
pub async fn bare() -> Rc<DaemonHandle> {
    let mut sources = sources();
    sources.store_dir = Some("/tmp/store".to_owned());
    Rc::new(start_daemon(DaemonOptions::new(sources, loopback())).await.unwrap())
}
