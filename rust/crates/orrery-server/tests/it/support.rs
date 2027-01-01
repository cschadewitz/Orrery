//! A client, and daemons to point it at.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use http::{HeaderMap, Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1::SendRequest;
use hyper_util::rt::TokioIo;
use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::PresetName;
use orrery_auth::resources::{ResourceResolver, RunFacts};
use orrery_auth::transport::{LoopbackAuthOptions, TokenAuthOptions};
use orrery_auth::{DaemonAuthOptions, SubscriptionSource};
use orrery_base::{FakeClock, Json, Result, Subscription, json};
use orrery_model::OrreryEvent;
use orrery_protocol::{DaemonCapability, PROTOCOL_VERSION};
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, start_daemon};
use orrery_store::{EventFilter, EventRange, EventStore, InMemoryEventStore};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

/// Runs a test the way the daemon runs everything.
pub use orrery_testkit::local as run;

/// Used by the borrowed `sshd.rs` alone.
#[cfg(target_os = "linux")]
pub fn text(path: &std::path::Path) -> String {
    path.to_str().expect("a path in UTF-8").to_owned()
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

/// A connection to a daemon, for one request or for many. It is cut and not closed when it goes: a closed one keeps
/// its port for half a minute on macOS and longer on Windows, and both have 16,384 of them for all connections
/// together, of which the tests here need more than that in a minute.
struct Connection {
    sender: SendRequest<Full<Bytes>>,
    running: JoinHandle<hyper::Result<()>>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.running.abort();
    }
}

impl Connection {
    async fn open(daemon: &DaemonHandle) -> Connection {
        let stream = TcpStream::connect((daemon.host.as_str(), daemon.port)).await.unwrap();
        stream.set_zero_linger().unwrap();
        Connection::over(stream).await
    }

    async fn over(stream: impl AsyncRead + AsyncWrite + Unpin + 'static) -> Connection {
        let (sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .unwrap();
        let running = tokio::task::spawn_local(connection);
        Connection { sender, running }
    }

    async fn fetch(&mut self, method: Method, path: &str, headers: &[(&str, &str)], body: &str) -> Answered {
        let mut request = Request::builder().method(method).uri(path);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request.body(Full::new(Bytes::from(body.to_owned()))).unwrap();
        let (head, body) = self.sender.send_request(request).await.unwrap().into_parts();
        Answered {
            status: head.status,
            headers: head.headers,
            body: body.collect().await.unwrap().to_bytes(),
        }
    }
}

/// One request to the address the daemon listens on.
async fn fetch_on(
    connection: &mut Connection,
    daemon: &DaemonHandle,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Answered {
    let host = format!("{}:{}", daemon.host, daemon.port);
    let mut all = vec![("host", host.as_str())];
    all.extend(headers);
    connection.fetch(method, path, &all, body).await
}

/// One request on a connection of its own, to the address the daemon listens on.
pub async fn fetch(
    daemon: &DaemonHandle,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Answered {
    let mut connection = Connection::open(daemon).await;
    fetch_on(&mut connection, daemon, method, path, headers, body).await
}

/// One request on this connection, which ends with it.
pub async fn fetch_over(
    stream: impl AsyncRead + AsyncWrite + Unpin + 'static,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Answered {
    Connection::over(stream).await.fetch(method, path, headers, body).await
}

/// The connection of one that asks a daemon thousands of times: open from one request to the next, and opened again
/// when the daemon has ended it.
#[derive(Default)]
pub struct Kept(RefCell<Option<Connection>>);

impl Kept {
    /// As [`fetch`]. Two at once have a connection each, and one of them is kept.
    pub async fn fetch(
        &self,
        daemon: &DaemonHandle,
        method: Method,
        path: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> Answered {
        let mut kept = self.0.take();
        if let Some(connection) = &mut kept
            && connection.sender.ready().await.is_err()
        {
            kept = None;
        }
        let mut connection = match kept {
            Some(connection) => connection,
            None => Connection::open(daemon).await,
        };
        let answered = fetch_on(&mut connection, daemon, method, path, headers, body).await;
        if answered.headers.get("connection").is_none_or(|said| said != "close") {
            self.0.replace(Some(connection));
        }
        answered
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

/// [`rpc`] with the credential `token`.
pub async fn rpc_as(daemon: &DaemonHandle, token: &str, envelope: &Json) -> Json {
    let bearer = format!("Bearer {token}");
    let body = orrery_js::json::stringify(envelope);
    let headers = [("authorization", bearer.as_str())];
    fetch(daemon, Method::POST, "/rpc", &headers, &body).await.json()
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

/// Nothing to find: the daemon under test serves no store.
pub struct NoResources;

#[async_trait(?Send)]
impl ResourceResolver for NoResources {
    async fn run(&self, _run_id: &str) -> Result<Option<RunFacts>> {
        Ok(None)
    }
    async fn input_run(&self, _request_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn artifact_run(&self, _artifact_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn claim_run(&self, _work_item_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn workflow_exists(&self, _workflow_id: &str) -> bool {
        false
    }
}

/// Token authentication, with what a test needs to issue a credential and to read the audit log.
pub struct TokenAuth {
    pub credentials: Rc<CredentialStore>,
    pub audit: Rc<MemoryAuditSink>,
}

impl TokenAuth {
    pub fn new() -> Self {
        TokenAuth {
            credentials: Rc::new(CredentialStore::in_memory().unwrap()),
            audit: Rc::default(),
        }
    }

    pub fn options(&self) -> DaemonAuthOptions {
        DaemonAuthOptions::Token(TokenAuthOptions {
            audit: Some(self.audit.clone()),
            ..TokenAuthOptions::new(
                self.credentials.clone(),
                OwnershipStore::in_memory(),
                Rc::new(NoResources),
            )
        })
    }

    pub async fn token(&self, principal: &str, preset: PresetName) -> String {
        let options = IssueOptions {
            principal: principal.to_owned(),
            preset: Some(preset),
            ..IssueOptions::default()
        };
        self.credentials.issue(options).await.unwrap().token
    }

    /// Why the last request was refused, and who sent it.
    pub fn last(&self) -> (Option<String>, Option<String>) {
        let records = self.audit.records.borrow();
        let last = records.last().unwrap();
        (last.reason.clone(), last.remote.clone())
    }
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

/// An empty in-memory event store, as the daemon's feed.
pub struct Feed(pub InMemoryEventStore);

impl Feed {
    pub fn new() -> Rc<Self> {
        Rc::new(Feed(InMemoryEventStore::new(Rc::new(FakeClock::new()))))
    }

    /// Append to the store the way an interpreter would; the daemon is subscribed to it.
    pub async fn append(&self, event_type: &str, run_id: &str, payload: Json) -> i64 {
        let input = json!({ "type": event_type, "runId": run_id, "payload": payload });
        let input = orrery_js::json::from_value(input).unwrap();
        self.0.append(input).await.unwrap().seq
    }
}

#[async_trait(?Send)]
impl SubscriptionSource for Feed {
    fn subscribe(&self, listener: Rc<dyn Fn(&OrreryEvent)>, run_id: Option<&str>) -> Subscription {
        self.0
            .subscribe(listener, run_id.map(EventFilter::run).unwrap_or_default())
    }

    async fn events_range(&self, run_id: &str, after: Option<i64>, limit: Option<i64>) -> Result<Vec<OrreryEvent>> {
        let range = EventRange {
            after,
            limit,
            ..EventRange::default()
        };
        self.0.read_range(run_id, range).await
    }
}

/// The answer to an upgrade that the daemon refuses: its status and its envelope.
pub async fn refused_upgrade(daemon: &DaemonHandle, headers: &[(&str, &str)]) -> (u16, Json) {
    let mut all = vec![
        ("connection", "Upgrade"),
        ("upgrade", "websocket"),
        ("sec-websocket-version", "13"),
        ("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="),
    ];
    all.extend(headers);
    let answered = fetch(daemon, Method::GET, "/socket", &all, "").await;
    assert_ne!(answered.status, StatusCode::SWITCHING_PROTOCOLS);
    (answered.status.as_u16(), answered.json())
}

/// A client of the socket.
pub struct Client {
    sink: SplitSink<WebSocketStream<TcpStream>, Message>,
    source: SplitStream<WebSocketStream<TcpStream>>,
    next: i64,
    /// The subprotocol that the daemon selected.
    pub protocol: Option<String>,
    /// Every message so far, in the order they came.
    pub frames: Vec<Json>,
    /// Every notification so far, in the order they came.
    pub notifications: Vec<Json>,
}

pub enum Arrived {
    Response(Json),
    Notification,
    Closed(Option<(u16, String)>),
}

impl Client {
    pub async fn open(daemon: &DaemonHandle) -> Client {
        Client::open_with(daemon, &[]).await
    }

    /// A connection of the credential `token`.
    pub async fn open_as(daemon: &DaemonHandle, token: &str) -> Client {
        Client::open_with(daemon, &[("authorization", &format!("Bearer {token}"))]).await
    }

    /// A connection whose upgrade has these headers too.
    pub async fn open_with(daemon: &DaemonHandle, headers: &[(&'static str, &str)]) -> Client {
        Client::connect(daemon.socket_url.as_deref().unwrap(), headers).await
    }

    pub async fn connect(url: &str, headers: &[(&'static str, &str)]) -> Client {
        Client::try_connect(url, headers).await.unwrap()
    }

    /// Fails when the daemon does not take the upgrade.
    pub async fn try_connect(
        url: &str,
        headers: &[(&'static str, &str)],
    ) -> std::result::Result<Client, tokio_tungstenite::tungstenite::Error> {
        let mut request = url.into_client_request().unwrap();
        for (name, value) in headers {
            request.headers_mut().insert(*name, value.parse().unwrap());
        }
        let stream = TcpStream::connect(request.uri().authority().unwrap().as_str())
            .await
            .unwrap();
        let (socket, response) = tokio_tungstenite::client_async(request, stream).await?;
        let protocol = response.headers().get("sec-websocket-protocol");
        let (sink, source) = socket.split();
        Ok(Client {
            sink,
            source,
            next: 1,
            protocol: protocol.map(|protocol| protocol.to_str().unwrap().to_owned()),
            frames: Vec::new(),
            notifications: Vec::new(),
        })
    }

    pub async fn send(&mut self, message: Message) {
        self.sink.send(message).await.unwrap();
    }

    pub async fn next(&mut self) -> Arrived {
        loop {
            match self.source.next().await {
                Some(Ok(Message::Text(text))) => {
                    let message = orrery_js::json::parse(text.as_str()).unwrap();
                    self.frames.push(message.clone());
                    if message["kind"] == json!("response") {
                        return Arrived::Response(message);
                    }
                    self.notifications.push(message);
                    return Arrived::Notification;
                }
                Some(Ok(Message::Close(frame))) => {
                    return Arrived::Closed(frame.map(|frame| (frame.code.into(), frame.reason.to_string())));
                }
                Some(Ok(_)) => {}
                Some(Err(_)) | None => return Arrived::Closed(None),
            }
        }
    }

    pub async fn response(&mut self) -> Json {
        loop {
            match self.next().await {
                Arrived::Response(message) => return message,
                Arrived::Notification => {}
                Arrived::Closed(frame) => panic!("closed: {frame:?}"),
            }
        }
    }

    pub async fn call(&mut self, method: &str, params: Json) -> Json {
        let id = self.next;
        self.next += 1;
        let text = orrery_js::json::stringify(&request(id, method, params));
        self.send(Message::text(text)).await;
        let answer = self.response().await;
        assert_eq!(answer["id"], json!(id));
        answer
    }

    /// The subscription's id, and how many frames its replay sent.
    pub async fn subscribe(&mut self, params: Json) -> (String, i64) {
        let answer = self.call("subscribe", params).await;
        assert_eq!(answer["ok"], json!(true), "{answer:?}");
        let id = answer["result"]["subscriptionId"].as_str().unwrap().to_owned();
        (id, answer["result"]["replayed"].as_i64().unwrap())
    }

    /// Reads until there is a notification that `wanted` accepts.
    pub async fn wait_until(&mut self, wanted: impl Fn(&Json) -> bool) {
        while !self.notifications.iter().any(&wanted) {
            if let Arrived::Closed(frame) = self.soon().await {
                panic!("closed: {frame:?}");
            }
        }
    }

    /// Reads to the end of the connection, and gives the code it was closed with.
    pub async fn closed(&mut self) -> Option<u16> {
        loop {
            if let Arrived::Closed(frame) = self.soon().await {
                return frame.map(|(code, _)| code);
            }
        }
    }

    /// `next`, for a test that would otherwise hang when what it waits for never comes.
    pub async fn soon(&mut self) -> Arrived {
        let next = tokio::time::timeout(Duration::from_secs(5), self.next()).await;
        next.expect("the daemon sent nothing for five seconds")
    }

    pub fn methods(&self) -> Vec<&str> {
        self.notifications
            .iter()
            .map(|message| message["method"].as_str().unwrap())
            .collect()
    }

    /// The params of the notifications of `method`, once there are `count` of them.
    pub async fn wait_for(&mut self, method: &str, count: usize) -> Vec<Json> {
        loop {
            let matching = self
                .notifications
                .iter()
                .filter(|message| message["method"] == json!(method));
            let matching: Vec<Json> = matching.map(|message| message["params"].clone()).collect();
            if matching.len() >= count {
                return matching;
            }
            match self.next().await {
                Arrived::Closed(frame) => panic!("closed: {frame:?}"),
                Arrived::Notification | Arrived::Response(_) => {}
            }
        }
    }
}

/// One credential's calls, over one of the two ways to ask the daemon.
pub enum Caller<'a> {
    Http(&'a DaemonHandle, &'a str),
    Socket(&'a mut Client),
}

impl Caller<'_> {
    /// The result of a call that is let in and succeeds.
    pub async fn read(&mut self, method: &str, params: &Json) -> Json {
        let answer = match self {
            Caller::Http(daemon, token) => rpc_as(daemon, token, &request(1, method, params.clone())).await,
            Caller::Socket(client) => client.call(method, params.clone()).await,
        };
        assert_eq!(answer["ok"], json!(true), "{method}: {answer:?}");
        answer["result"].clone()
    }
}
