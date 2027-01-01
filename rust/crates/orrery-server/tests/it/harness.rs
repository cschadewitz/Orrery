//! `packages/daemon/test/security-harness.ts`: a token-authenticated daemon over a real orchestrator,
//! with principals that can and cannot see each other's work.
//!
//! Runs are started through `runs.start` by the principals themselves, so ownership is attributed the
//! way it is in production, and each parks at a gate (`PausingHumanInput`), so there is a live decision
//! to authorize. One more run is started on the orchestrator directly: the run a CLI or a
//! pre-authentication daemon would have left, which nobody owns.

use std::rc::Rc;

use async_trait::async_trait;
use http::Method;
use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::credentials::{CredentialStore, IssueOptions, Issued};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Grant, Permission, PresetName, ResourceScope, RunScope};
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, EngineSource};
use orrery_base::{Clock, FakeClock, Json, OrreryError, Result, json};
use orrery_config::{ConfigModel, ConfigModelOptions};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::parse_workflow;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions, RunLeaseOptions};
use orrery_protocol::DaemonCapability;
use orrery_reads::read_model::ReadModel;
use orrery_run::human_input::PausingHumanInput;
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_run::orchestrator::{
    Orchestrator as _, OrchestratorControl as _, SessionFactory, SessionOrigin, StartRunOptions,
};
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, start_daemon};
use orrery_store::{Stores, memory_stores};
use orrery_testkit::TempWorkspace;

use crate::support::{Answered, fetch, request};

fn gated(id: &str) -> String {
    format!(
        r#"
id: {id}
name: {id}
start: s
nodes:
  s: {{ type: start }}
  gate: {{ type: gate, question: "Ship it?", options: [ship, hold] }}
  shipped: {{ type: end }}
  held: {{ type: end, outcome: failure }}
edges:
  - {{ from: s, to: gate }}
  - {{ from: gate, to: shipped, when: "choice == 'ship'" }}
  - {{ from: gate, to: held }}
"#
    )
}

/// Opens no session.
pub struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("this test opens no agent"))
    }
}

/// One value for each caller: the token it signs in with, or its credential's id.
pub struct Callers {
    pub owner: String,
    pub alice: String,
    pub bob: String,
    pub viewer: String,
    /// `client` over the workflow `gated` alone.
    pub narrow: String,
    /// alice, who may only read runs.
    pub runs_only: String,
}

/// One value for each parked run: alice's, bob's, and the one nobody owns.
pub struct Parked {
    pub alice: String,
    pub bob: String,
    pub legacy: String,
}

/// What a harness is made of, before its daemon starts.
pub struct Parts {
    pub stores: Stores,
    pub orchestrator: Rc<Orchestrator>,
    pub reads: Rc<ReadModel>,
    pub credentials: Rc<CredentialStore>,
    pub ownership: OwnershipStore,
    pub audit: Rc<MemoryAuditSink>,
}

pub struct Harness {
    pub daemon: Rc<DaemonHandle>,
    pub stores: Stores,
    pub orchestrator: Rc<Orchestrator>,
    pub credentials: Rc<CredentialStore>,
    pub ownership: OwnershipStore,
    pub audit: Rc<MemoryAuditSink>,
    pub tokens: Callers,
    pub ids: Callers,
    pub runs: Parked,
    /// The open gate in each run.
    pub gates: Parked,
    _dir: TempWorkspace,
}

pub fn scope(workflows: Option<&[&str]>) -> ResourceScope {
    ResourceScope {
        workflows: match workflows {
            None => Grant::All,
            Some(named) => Grant::Only(named.iter().map(|&id| id.to_owned()).collect()),
        },
        runs: RunScope::Owned,
        plans: None,
    }
}

async fn issue(credentials: &CredentialStore, principal: &str, options: IssueOptions) -> Issued {
    let options = IssueOptions {
        principal: principal.to_owned(),
        ..options
    };
    credentials.issue(options).await.unwrap()
}

/// The harness of a daemon as `security-harness.ts` starts it.
pub async fn harness() -> Harness {
    harness_with(|_, _| {}).await
}

/// `change` is given the daemon's options before it starts: a workspace identity, a dashboard, an
/// ingress listener.
pub async fn harness_with(change: impl FnOnce(&Parts, &mut DaemonOptions)) -> Harness {
    harness_over(|clock| memory_stores(Some(clock)), change).await
}

/// The same daemon over the stores `open` opens.
pub async fn harness_over(
    open: impl FnOnce(Rc<dyn Clock>) -> Stores,
    change: impl FnOnce(&Parts, &mut DaemonOptions),
) -> Harness {
    let clock = Rc::new(FakeClock::new());
    let shared: Rc<dyn Clock> = clock.clone();
    let stores = open(shared.clone());
    let mut workflows = WorkflowRegistry::default();
    for id in ["gated", "other", "secret"] {
        workflows.register(parse_workflow(&gated(id), "test.yaml").unwrap());
    }
    let orchestrator = Orchestrator::new(OrchestratorOptions {
        human_input: Some(Rc::new(PausingHumanInput)),
        clock: Some(shared.clone()),
        lease: RunLeaseOptions {
            ttl_ms: Some(120_000),
            ..RunLeaseOptions::default()
        },
        ..OrchestratorOptions::new(
            stores.clone(),
            Rc::new(AgentRegistry::new(shared)),
            Rc::new(workflows),
            Rc::new(TemplateRegistry::default()),
            Rc::new(NoAgents),
        )
    });
    let dir = TempWorkspace::new();
    let reads = Rc::new(ReadModel::new(orchestrator.clone(), None));
    let parts = Parts {
        credentials: Rc::new(CredentialStore::in_memory().unwrap()),
        ownership: OwnershipStore::in_memory(),
        audit: Rc::default(),
        stores,
        orchestrator,
        reads,
    };
    let (tokens, ids) = callers(&parts.credentials).await;

    let mut options = options(&parts, &dir);
    change(&parts, &mut options);
    let daemon = Rc::new(start_daemon(options).await.unwrap());

    let alice = started(&daemon, &tokens.alice, "gated").await;
    let bob = started(&daemon, &tokens.bob, "gated").await;
    let start = StartRunOptions {
        workflow_id: Some("other".to_owned()),
        ..StartRunOptions::default()
    };
    let legacy = parts.orchestrator.start_run(start, None).await.unwrap();
    parts.orchestrator.run(&legacy).await.unwrap();
    let gate_of = async |run_id: &str| {
        let open = parts.orchestrator.pending_inputs(Some(run_id), None).await.unwrap();
        open[0].id.clone()
    };
    let gates = Parked {
        alice: gate_of(&alice).await,
        bob: gate_of(&bob).await,
        legacy: gate_of(&legacy).await,
    };
    Harness {
        daemon,
        stores: parts.stores,
        orchestrator: parts.orchestrator,
        credentials: parts.credentials,
        ownership: parts.ownership,
        audit: parts.audit,
        tokens,
        ids,
        runs: Parked { alice, bob, legacy },
        gates,
        _dir: dir,
    }
}

async fn callers(credentials: &CredentialStore) -> (Callers, Callers) {
    let preset = |preset| IssueOptions {
        preset: Some(preset),
        ..IssueOptions::default()
    };
    let owner = issue(credentials, "owner", preset(PresetName::Owner)).await;
    let alice = issue(credentials, "alice", preset(PresetName::Client)).await;
    let bob = issue(credentials, "bob", preset(PresetName::Client)).await;
    let viewer = issue(credentials, "viewer", preset(PresetName::Viewer)).await;
    let narrowed = IssueOptions {
        scope: Some(scope(Some(&["gated"]))),
        ..preset(PresetName::Client)
    };
    let narrow = issue(credentials, "narrow", narrowed).await;
    let only_runs = IssueOptions {
        permissions: Some(vec![Permission::RunsRead]),
        scope: Some(scope(None)),
        ..IssueOptions::default()
    };
    let runs_only = issue(credentials, "alice", only_runs).await;
    let each = |of: fn(&Issued) -> &str| Callers {
        owner: of(&owner).to_owned(),
        alice: of(&alice).to_owned(),
        bob: of(&bob).to_owned(),
        viewer: of(&viewer).to_owned(),
        narrow: of(&narrow).to_owned(),
        runs_only: of(&runs_only).to_owned(),
    };
    (each(|issued| &issued.token), each(|issued| &issued.credential.id))
}

fn options(parts: &Parts, dir: &TempWorkspace) -> DaemonOptions {
    let config = ConfigModel::new(ConfigModelOptions {
        config_dir: dir.path().to_string_lossy().into_owned(),
        generations: None,
        config_file: None,
        permissions_file: None,
        clock: None,
    });
    let engine = EngineSource::new(parts.orchestrator.clone());
    let sources = MethodSources {
        store_dir: Some("/srv/store".to_owned()),
        deployment: orrery_js::json::from_value(json!({
            "kind": "managed",
            "adapter": "/opt/orrery/orrery-release.py",
            "manifest": "/etc/orrery/deployment.json",
            "ring": "preview",
        }))
        .unwrap(),
        reads: Some(parts.reads.clone()),
        control: Some(Rc::new(ControlModel::new(ControlModelOptions {
            orchestrator: parts.orchestrator.clone(),
            reads: parts.reads.clone(),
            generations: None,
            permissions_file: None,
            config: Some(config.clone()),
            clock: None,
        }))),
        config: Some(config),
        source: Some(engine.clone()),
        ..MethodSources::new(
            "0.0.0-security",
            vec![
                DaemonCapability::RunsRead,
                DaemonCapability::RunsSubscribe,
                DaemonCapability::RunsControl,
            ],
        )
    };
    let auth = TokenAuthOptions {
        audit: Some(parts.audit.clone()),
        ..TokenAuthOptions::new(parts.credentials.clone(), parts.ownership.clone(), engine)
    };
    DaemonOptions::new(sources, DaemonAuthOptions::Token(auth))
}

/// `runs.start`, and the run's id.
pub async fn started(daemon: &DaemonHandle, token: &str, workflow_id: &str) -> String {
    let answer = rpc(daemon, Some(token), "runs.start", json!({ "workflowId": workflow_id })).await;
    let body = answer.json();
    assert_eq!(body["ok"], json!(true), "runs.start failed: {body}");
    body["result"]["runId"].as_str().unwrap().to_owned()
}

/// `POST /rpc` as the credential `token`, or as nobody.
pub async fn rpc(daemon: &DaemonHandle, token: Option<&str>, method: &str, params: Json) -> Answered {
    let bearer = token.map(|token| format!("Bearer {token}"));
    let mut headers = vec![("content-type", "application/json")];
    headers.extend(bearer.as_deref().map(|bearer| ("authorization", bearer)));
    let body = orrery_js::json::stringify(&request(7, method, params));
    fetch(daemon, Method::POST, "/rpc", &headers, &body).await
}

impl Harness {
    /// One call, and its envelope.
    pub async fn rpc(&self, token: &str, method: &str, params: Json) -> Json {
        rpc(&self.daemon, Some(token), method, params).await.json()
    }

    /// One call that is answered, and its result.
    #[track_caller]
    pub fn result(&self, token: &str, method: &str, params: Json) -> impl Future<Output = Json> {
        let at = std::panic::Location::caller();
        let (method, call) = (method.to_owned(), self.rpc(token, method, params));
        async move {
            let answer = call.await;
            assert_eq!(answer["ok"], json!(true), "{method} at {at}: {answer}");
            answer["result"].clone()
        }
    }

    pub async fn append(&self, event_type: &str, run_id: &str, payload: Json) -> i64 {
        let input = json!({ "type": event_type, "runId": run_id, "payload": payload });
        let input = orrery_js::json::from_value(input).unwrap();
        self.stores.events.append(input).await.unwrap().seq
    }

    pub async fn close(&self) {
        self.daemon.close().await.unwrap();
    }
}

#[test]
fn each_caller_has_a_parked_run_and_sees_only_what_its_grants_allow() {
    crate::support::run(async {
        let h = harness().await;
        let listed = async |token: &str| {
            let page = h.result(token, "runs.list", json!({})).await;
            let mut ids: Vec<String> = page["runs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|run| run["id"].as_str().unwrap().to_owned())
                .collect();
            ids.sort();
            ids
        };
        let mut all = vec![h.runs.alice.clone(), h.runs.bob.clone(), h.runs.legacy.clone()];
        all.sort();
        assert_eq!(listed(&h.tokens.owner).await, all);
        assert_eq!(listed(&h.tokens.viewer).await, all);
        assert_eq!(listed(&h.tokens.alice).await, [h.runs.alice.as_str()]);
        assert_eq!(listed(&h.tokens.runs_only).await, [h.runs.alice.as_str()]);
        assert_eq!(listed(&h.tokens.narrow).await, [""; 0]);
        h.close().await;
    });
}
