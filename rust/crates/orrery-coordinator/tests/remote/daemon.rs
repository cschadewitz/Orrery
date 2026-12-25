//! The daemon at the far side of a link: a real daemon over an empty store, with token authentication,
//! behind a front that answers its operator reads. The front is there only because the server does not
//! have those methods yet; what it answers is what the TypeScript daemon answers with the same store and
//! the same credentials.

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
use orrery_auth::principal::{Permission, PresetName, holds};
use orrery_auth::transport::TokenAuthOptions;
use orrery_base::{Json, iso_from_ms, json, spawn, system_clock};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_core::template::TemplateRegistry;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_js::json::{from_value, parse_slice, stringify, to_value};
use orrery_protocol::generated::{DISCOVERY_ADDED_AFTER_2_36, ResponseMessage};
use orrery_protocol::handshake::HelloResultIdentity;
use orrery_protocol::{DaemonCapability, OperatorTarget, PROTOCOL_VERSION, ProtocolError};
use orrery_reads::read_model::ReadModel;
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_server::{CoordinatorSource, DaemonHandle, DaemonOptions, MethodSources, start_daemon};
use orrery_store::memory_stores;
use orrery_sys::crypto::random_uuid;
use tokio::net::TcpStream;

use crate::scripted::{Factory, ScriptedCoordinator};

/// The revision of a page of no runs.
const NO_RUNS: &str = "bd3c29b5017fb95361c1ecf94c8056709f26a078b45a245a62d86ed95a7b24d5";
const COLLECTIONS: [&str; 7] = [
    "events",
    "steps",
    "children",
    "artifacts",
    "provenance",
    "inputs",
    "runs",
];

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
    let orchestrator = Orchestrator::new(OrchestratorOptions::new(
        memory_stores(None),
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
        engine: None,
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
        self.forwarded.borrow_mut().push(method.clone());
        if !matches!(&*method, "hello" | "operator.discover" | "operator.page") {
            return post(&self.daemon, token, &envelope).await;
        }
        // A credential that is not good is refused here, as it is before any method.
        let hello = if method == "hello" {
            envelope.clone()
        } else {
            let params = json!({ "client": "test", "protocol": PROTOCOL_VERSION });
            request("hello", params)
        };
        let (status, mut answer) = post(&self.daemon, token, &hello).await;
        if answer["ok"] != json!(true) {
            return (status, answer);
        }
        self.add_operator_reads(token, &mut answer["result"]);
        let result = match &*method {
            "operator.discover" => self.discover(token, &answer["result"]),
            "operator.page" => self.page(&envelope["params"]),
            _ => return (status, answer),
        };
        let id = &envelope["id"];
        let answer = match result {
            Ok(result) => json!({ "kind": "response", "id": id, "ok": true, "result": result }),
            Err(error) => json!({ "kind": "response", "id": id, "ok": false, "error": error }),
        };
        (status, answer)
    }

    /// The operator methods `token` may call, where the TypeScript daemon lists them in its `hello`.
    fn add_operator_reads(&self, token: &str, hello: &mut Json) {
        let principal = self.credentials.authenticate(token).unwrap();
        let methods = hello["methods"].as_array_mut().unwrap();
        let mut insert = |before: &str, names: &[(&str, Permission)]| {
            let at = methods.iter().position(|name| name == before);
            let names = names
                .iter()
                .filter(|(_, permission)| holds(&principal, *permission))
                .map(|(name, _)| Json::from(*name));
            let at = at.unwrap_or(methods.len());
            methods.splice(at..at, names);
        };
        insert(
            "subscribe",
            &[
                ("operator.discover", Permission::RunsRead),
                ("operator.page", Permission::RunsRead),
            ],
        );
        insert(
            "maintenance",
            &[
                ("operator.cancel", Permission::RunsControl),
                ("operator.answer", Permission::InputsAnswer),
                ("operator.liveSession", Permission::RunsRead),
                ("operator.controlSession", Permission::RunsControl),
            ],
        );
        let capabilities = hello["capabilities"].as_array_mut().unwrap();
        capabilities.splice(0..0, ["operator.discover", "operator.page"].map(Json::from));
    }

    fn discover(&self, token: &str, hello: &Json) -> Answer {
        let principal = self.credentials.authenticate(token).unwrap();
        let all = hello["methods"].as_array().unwrap();
        let legacy = all
            .iter()
            .filter(|method| !DISCOVERY_ADDED_AFTER_2_36.contains(&method.as_str().unwrap()));
        let mut scope = to_value(&principal.scope);
        scope["permissions"] = to_value(&principal.permissions);
        Ok(json!({
            "orcaVersion": hello["orreryVersion"],
            "target": self.target,
            "protocol": hello["protocol"],
            "orreryVersion": hello["orreryVersion"],
            "principalId": principal.id,
            "authentication": "credential",
            "scope": scope,
            "operations": legacy.collect::<Vec<_>>(),
            "allOperations": all,
            "collections": COLLECTIONS,
            "asOf": iso_from_ms(system_clock().now()),
        }))
    }

    /// A page of its runs, of which it has none.
    fn page(&self, params: &Json) -> Answer {
        assert_eq!(
            params["collection"],
            json!("runs"),
            "a stand-in has no other collection"
        );
        if params["target"] != to_value(&self.target) {
            return Err(ProtocolError {
                code: "RUN_STATE".to_owned(),
                message: "Target changed; discover the deployment again".to_owned(),
                details: None,
            });
        }
        Ok(json!({
            "target": self.target,
            "items": [],
            "asOf": iso_from_ms(system_clock().now()),
            "revision": NO_RUNS,
            "truncated": false,
            "restartRequired": false,
        }))
    }
}
