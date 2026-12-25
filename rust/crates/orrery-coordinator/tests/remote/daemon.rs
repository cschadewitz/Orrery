//! The daemon at the far side of a link: a real daemon over an empty store, with token authentication.

use std::cell::RefCell;
use std::rc::Rc;

use bytes::Bytes;
use http::{Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper_util::rt::TokioIo;
use orrery_auth::DaemonAuthOptions;
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::engine::EngineSource;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::PresetName;
use orrery_auth::transport::TokenAuthOptions;
use orrery_base::{Json, json, spawn, system_clock};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_core::template::TemplateRegistry;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_js::json::{from_value, parse_slice, stringify};
use orrery_protocol::generated::ResponseMessage;
use orrery_protocol::handshake::HelloResultIdentity;
use orrery_protocol::{DaemonCapability, OperatorTarget, ProtocolError};
use orrery_reads::read_model::ReadModel;
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_server::{CoordinatorSource, DaemonHandle, DaemonOptions, MethodSources, OperatorSources, start_daemon};
use orrery_store::memory_stores;
use orrery_sys::crypto::random_uuid;
use tokio::net::TcpStream;

use crate::scripted::{Factory, ScriptedCoordinator};

pub fn random_target() -> OperatorTarget {
    OperatorTarget {
        workspace_id: random_uuid(),
        instance_id: random_uuid(),
    }
}

/// What a daemon under test is, beside its empty store.
pub struct Served<'a> {
    pub version: &'a str,
    pub capabilities: Vec<DaemonCapability>,
    pub identity: OperatorTarget,
    pub credentials: &'a Rc<CredentialStore>,
    pub coordinator: Option<CoordinatorSource>,
}

/// A daemon that reads and drives an empty store in memory, for whoever holds one of its credentials.
pub async fn serve(served: Served<'_>) -> DaemonHandle {
    let clock = system_clock();
    let stores = memory_stores(None);
    let events = stores.events.clone();
    let orchestrator = Orchestrator::new(OrchestratorOptions::new(
        stores,
        Rc::new(AgentRegistry::new(clock)),
        Rc::new(WorkflowRegistry::default()),
        Rc::new(TemplateRegistry::default()),
        Rc::new(Factory(ScriptedCoordinator::playing(Vec::new()))),
    ));
    let engine = EngineSource::new(orchestrator.clone());
    let reads = Rc::new(ReadModel::new(orchestrator.clone(), None));
    let mut sources = MethodSources::new(served.version, served.capabilities);
    sources.identity = Some(HelloResultIdentity {
        workspace_id: served.identity.workspace_id.clone(),
        instance_id: served.identity.instance_id.clone(),
    });
    sources.control = Some(Rc::new(ControlModel::new(ControlModelOptions {
        orchestrator,
        reads: reads.clone(),
        generations: None,
        permissions_file: None,
        config: None,
        clock: None,
    })));
    sources.reads = Some(reads);
    sources.source = Some(engine.clone());
    let auth = TokenAuthOptions::new(served.credentials.clone(), OwnershipStore::in_memory(), engine);
    let mut options = DaemonOptions::new(sources, DaemonAuthOptions::Token(auth));
    options.workspace_id = Some(served.identity.workspace_id);
    options.operator = Some(OperatorSources::new(events));
    options.coordinator = served.coordinator;
    start_daemon(options).await.unwrap()
}

/// `POST /rpc` with one envelope, as the credential `token`.
pub async fn post(daemon: &DaemonHandle, token: &str, envelope: &Json) -> (StatusCode, Json) {
    let stream = TcpStream::connect((daemon.host.as_str(), daemon.port)).await.unwrap();
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .unwrap();
    spawn(connection);
    let request = Request::post("/rpc")
        .header("host", format!("{}:{}", daemon.host, daemon.port))
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
        .body(Full::new(Bytes::from(stringify(envelope))))
        .unwrap();
    let response = sender.send_request(request).await.unwrap();
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, parse_slice(&body).unwrap())
}

pub fn request(method: &str, params: Json) -> Json {
    json!({ "kind": "request", "id": 1, "method": method, "params": params })
}

pub type Answer = Result<Json, ProtocolError>;

/// What an envelope answers.
pub fn answer_of(envelope: Json) -> Answer {
    match from_value(envelope).unwrap() {
        ResponseMessage::Ok(answer) => Ok(answer.result),
        ResponseMessage::NotOk(answer) => Err(answer.error),
    }
}

/// The code an answer was refused with.
#[track_caller]
pub fn code(answer: &Answer) -> &str {
    match answer {
        Ok(result) => panic!("answered {result}"),
        Err(error) => &error.code,
    }
}

/// A daemon of release 1.2.3 that is linked to.
pub struct RemoteDaemon {
    pub target: OperatorTarget,
    pub credentials: Rc<CredentialStore>,
    /// The methods asked of it, in order.
    pub forwarded: RefCell<Vec<String>>,
    daemon: DaemonHandle,
}

impl RemoteDaemon {
    pub async fn start() -> Rc<Self> {
        let credentials = Rc::new(CredentialStore::in_memory().unwrap());
        Self::serving(random_target(), &credentials).await
    }

    pub async fn serving(target: OperatorTarget, credentials: &Rc<CredentialStore>) -> Rc<Self> {
        let daemon = serve(Served {
            version: "1.2.3",
            capabilities: vec![DaemonCapability::RunsRead, DaemonCapability::RunsControl],
            identity: target.clone(),
            credentials,
            coordinator: None,
        })
        .await;
        Rc::new(RemoteDaemon {
            target,
            credentials: credentials.clone(),
            forwarded: RefCell::default(),
            daemon,
        })
    }

    /// The token of a new credential.
    pub async fn issue(&self, principal: &str, preset: PresetName) -> String {
        let options = IssueOptions {
            principal: principal.to_owned(),
            preset: Some(preset),
            ..IssueOptions::default()
        };
        self.credentials.issue(options).await.unwrap().token
    }

    pub async fn rpc(&self, token: &str, method: &str, params: Json) -> Answer {
        answer_of(self.answer(token, request(method, params)).await.1)
    }

    /// The answer to one request, and its status.
    pub async fn answer(&self, token: &str, envelope: Json) -> (StatusCode, Json) {
        let method = envelope["method"].as_str().unwrap().to_owned();
        self.forwarded.borrow_mut().push(method);
        post(&self.daemon, token, &envelope).await
    }
}
