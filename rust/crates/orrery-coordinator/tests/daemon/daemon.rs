//! A daemon with token authentication over a [`Fixture`], and what a test does with one: issue a
//! credential, call a method over HTTP, and hold a socket.
//!
//! Its credentials, their ownership and its audit log are in memory. A test gives it the coordinator it
//! wants: a model of its own, or the service (see `coordinated`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use bytes::Bytes;
use futures_util::stream::SplitSink;
use futures_util::{SinkExt, StreamExt};
use http::Request;
use http_body_util::{BodyExt, Full};
use hyper_util::rt::TokioIo;
use orrery_auth::DaemonAuthOptions;
use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::credentials::{CredentialStore, IssueOptions, Issued};
use orrery_auth::engine::EngineSource;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::PresetName;
use orrery_auth::transport::TokenAuthOptions;
use orrery_base::{Json, json, spawn};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_js::json::{from_value, parse, parse_slice, stringify};
use orrery_protocol::generated::ResponseMessage;
use orrery_protocol::handshake::HelloResultIdentity;
use orrery_protocol::{DaemonCapability, OperatorTarget, PROTOCOL_VERSION, ProtocolError};
use orrery_reads::read_model::ReadModel;
use orrery_server::{CoordinatorSource, DaemonHandle, DaemonOptions, MethodSources, OperatorSources, start_daemon};
use orrery_sys::crypto::random_uuid;
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use crate::fixture::Fixture;

/// What a method answered, or the error it was refused with.
pub type Answer = Result<Json, ProtocolError>;

/// What a daemon under test is made of. A second daemon over the same fixture and credentials is the
/// first one restarted.
pub struct Parts {
    pub fixture: Rc<Fixture>,
    pub credentials: Rc<CredentialStore>,
    /// A `--read-only` daemon: no control, and only the capability to read runs.
    pub read_only: bool,
    pub coordinator: Option<CoordinatorSource>,
    /// What else a suite's daemon answers from, set on the options just before it starts.
    pub with: Option<Box<dyn FnOnce(&mut DaemonOptions)>>,
}

impl Parts {
    /// One that reads and drives `fixture`, with no credential yet and no coordinator.
    pub fn over(fixture: Fixture) -> Self {
        Parts {
            fixture: Rc::new(fixture),
            credentials: Rc::new(CredentialStore::in_memory().unwrap()),
            read_only: false,
            coordinator: None,
            with: None,
        }
    }
}

pub struct Daemon {
    pub fixture: Rc<Fixture>,
    pub credentials: Rc<CredentialStore>,
    pub audit: Rc<MemoryAuditSink>,
    pub target: OperatorTarget,
    handle: DaemonHandle,
}

impl Daemon {
    pub async fn start(parts: Parts) -> Self {
        let Parts {
            fixture, credentials, ..
        } = parts;
        let audit = Rc::new(MemoryAuditSink::default());
        let target = OperatorTarget {
            workspace_id: random_uuid(),
            instance_id: random_uuid(),
        };
        let orchestrator = fixture.orchestrator.clone();
        let engine = EngineSource::new(orchestrator.clone());
        let reads = Rc::new(ReadModel::new(orchestrator.clone(), None));
        let mut capabilities = vec![DaemonCapability::RunsRead];
        if !parts.read_only {
            capabilities.push(DaemonCapability::RunsControl);
        }
        let mut sources = MethodSources::new("test", capabilities);
        sources.identity = Some(HelloResultIdentity {
            workspace_id: target.workspace_id.clone(),
            instance_id: target.instance_id.clone(),
        });
        if !parts.read_only {
            sources.control = Some(Rc::new(ControlModel::new(ControlModelOptions {
                orchestrator,
                reads: reads.clone(),
                generations: None,
                permissions_file: None,
                config: None,
                clock: None,
            })));
        }
        sources.reads = Some(reads);
        sources.source = Some(engine.clone());
        let auth = TokenAuthOptions {
            audit: Some(audit.clone()),
            ..TokenAuthOptions::new(credentials.clone(), OwnershipStore::in_memory(), engine)
        };
        let mut options = DaemonOptions::new(sources, DaemonAuthOptions::Token(auth));
        options.workspace_id = Some(target.workspace_id.clone());
        options.operator = Some(OperatorSources::new(fixture.stores.events.clone()));
        options.coordinator = parts.coordinator;
        if let Some(with) = parts.with {
            with(&mut options);
        }
        Daemon {
            handle: start_daemon(options).await.unwrap(),
            fixture,
            credentials,
            audit,
            target,
        }
    }

    /// A new credential of `principal`.
    pub async fn issue(&self, principal: &str, preset: PresetName) -> Issued {
        let options = IssueOptions {
            principal: principal.to_owned(),
            preset: Some(preset),
            ..IssueOptions::default()
        };
        self.credentials.issue(options).await.unwrap()
    }

    /// One request on a connection of its own.
    pub async fn call(&self, token: &str, method: &str, params: Json) -> Answer {
        let at = (self.handle.host.as_str(), self.handle.port);
        let stream = TcpStream::connect(at).await.unwrap();
        let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .unwrap();
        spawn(connection);
        let envelope = stringify(&request(1, method, params));
        let request = Request::post("/rpc")
            .header("host", format!("{}:{}", self.handle.host, self.handle.port))
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"))
            .body(Full::new(Bytes::from(envelope)))
            .unwrap();
        let response = sender.send_request(request).await.unwrap();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        answer_of(parse_slice(&body).unwrap())
    }

    /// The methods its `hello` lists to a credential.
    pub async fn methods(&self, token: &str) -> Vec<String> {
        let hello = self.call(token, "hello", hello()).await.unwrap();
        from_value(hello["methods"].clone()).unwrap()
    }

    /// A socket of the credential `token`, open until it is dropped.
    pub async fn socket(&self, token: &str) -> Socket {
        let mut upgrade = self.handle.socket_url.clone().unwrap().into_client_request().unwrap();
        let headers = upgrade.headers_mut();
        headers.insert("authorization", format!("Bearer {token}").parse().unwrap());
        headers.insert("sec-websocket-protocol", "orrery.v1".parse().unwrap());
        let at = (self.handle.host.as_str(), self.handle.port);
        let stream = TcpStream::connect(at).await.unwrap();
        let (socket, _) = tokio_tungstenite::client_async(upgrade, stream).await.unwrap();
        Socket::over(socket)
    }

    /// Closes it, and waits for all it runs to end.
    pub async fn close(self) {
        self.handle.close().await.unwrap();
    }
}

/// What a client of these tests says first.
pub fn hello() -> Json {
    json!({ "client": "test", "protocol": PROTOCOL_VERSION })
}

fn request(id: i64, method: &str, params: Json) -> Json {
    json!({ "kind": "request", "id": id, "method": method, "params": params })
}

/// What an envelope answers.
#[track_caller]
fn answer_of(envelope: Json) -> Answer {
    match from_value(envelope).unwrap() {
        ResponseMessage::Ok(answer) => Ok(answer.result),
        ResponseMessage::NotOk(answer) => Err(answer.error),
    }
}

/// What an answer was refused with: its code, and the `reason` when it has one.
#[track_caller]
pub fn refused(answer: &Answer) -> (&str, Option<&str>) {
    match answer {
        Ok(result) => panic!("answered {result}"),
        Err(error) => {
            let details = error.details.as_ref();
            let reason = details.and_then(|details| details.get("reason"));
            (&error.code, reason.and_then(Json::as_str))
        }
    }
}

/// What the task that reads a socket leaves for the test.
#[derive(Default)]
struct Heard {
    /// Every notification so far, in the order they came: its method and its params.
    notifications: RefCell<Vec<(String, Json)>>,
    waiting: RefCell<HashMap<i64, oneshot::Sender<Json>>>,
}

/// A client of the socket. It reads all the time, so a test can wait for what comes with
/// `until(|| …)` while it does something else.
pub struct Socket {
    sink: tokio::sync::Mutex<SplitSink<WebSocketStream<TcpStream>, Message>>,
    heard: Rc<Heard>,
    next: Cell<i64>,
    reader: tokio::task::AbortHandle,
}

impl Socket {
    fn over(socket: WebSocketStream<TcpStream>) -> Self {
        let (sink, mut source) = socket.split();
        let heard = Rc::new(Heard::default());
        let hears = heard.clone();
        let reader = tokio::task::spawn_local(async move {
            while let Some(Ok(message)) = source.next().await {
                let Message::Text(text) = message else {
                    continue;
                };
                let mut frame = parse(text.as_str()).unwrap();
                if frame["kind"] == json!("response") {
                    let id = frame["id"].as_i64().unwrap();
                    if let Some(waits) = hears.waiting.borrow_mut().remove(&id) {
                        // The test may have given up on the answer.
                        _ = waits.send(frame);
                    }
                    continue;
                }
                let method = frame["method"].as_str().unwrap().to_owned();
                hears.notifications.borrow_mut().push((method, frame["params"].take()));
            }
            // No answer comes any more: whoever waits for one is told.
            hears.waiting.borrow_mut().clear();
        });
        Socket {
            sink: tokio::sync::Mutex::new(sink),
            heard,
            next: Cell::new(1),
            reader: reader.abort_handle(),
        }
    }

    /// One request, and its answer. Several may wait at once.
    pub async fn call(&self, method: &str, params: Json) -> Answer {
        let id = self.next.replace(self.next.get() + 1);
        let (told, answer) = oneshot::channel();
        self.heard.waiting.borrow_mut().insert(id, told);
        let frame = Message::text(stringify(&request(id, method, params)));
        self.sink.lock().await.send(frame).await.unwrap();
        answer_of(answer.await.expect("the socket closed before it answered"))
    }

    /// The params of every notification of `method` so far, in the order they came.
    pub fn heard(&self, method: &str) -> Vec<Json> {
        let all = self.heard.notifications.borrow();
        let of = all.iter().filter(|(name, _)| name == method);
        of.map(|(_, params)| params.clone()).collect()
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        self.reader.abort();
    }
}
