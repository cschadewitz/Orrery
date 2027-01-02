//! A token-authenticated daemon over a real orchestrator, with principals that can and cannot see
//! each other's work: the fixture that the `security` tests drive. From
//! packages/daemon/test/security-harness.ts.
//!
//! Runs are started through `runs.start` by the principals themselves, so ownership is attributed the
//! way it is in production, and each parks at a gate so there is a live decision to authorize. One more
//! run is started on the orchestrator directly: the run a CLI or a pre-authentication daemon would have
//! left, which nobody owns.

use std::path::Path;
use std::rc::Rc;

use async_trait::async_trait;
use http::Method;
use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::credentials::{CredentialStore, IssueOptions, Issued};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Grant, Permission, PresetName, ResourceScope, RunScope};
use orrery_auth::private_file::write_private_file;
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, EngineSource, MethodTable};
use orrery_base::{Clock, FakeClock, Json, OrreryError, Result, json};
use orrery_config::{ConfigModel, ConfigModelOptions};
use orrery_contracts::agents::AgentHost;
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_core::template::TemplateRegistry;
use orrery_core::util::hash::sha256;
use orrery_core::workflow::parse_workflow;
use orrery_engine::orchestrator::{Orchestrator as Engine, OrchestratorOptions};
use orrery_js::json::{from_value, parse, stringify, to_value};
use orrery_model::{ORRERY_EVENT_SCHEMA, OrreryEvent, OrreryEventInput, RunStatus, WorkflowDefinition};
use orrery_protocol::DaemonCapability;
use orrery_reads::ReadModel;
use orrery_reads::files::WorkspaceFileOptions;
use orrery_run::human_input::PausingHumanInput;
use orrery_run::model::{AgentRegistry, AgentSession, OpenSessionOptions, WorkflowRegistry};
use orrery_run::orchestrator::{OrchestratorControl, SessionFactory, SessionOrigin, StartRunOptions};
use orrery_run::workspace::{LocalWorkspaceProvider, WorkspaceProvider};
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, methods_for, start_daemon};
use orrery_store::{EventStore, Stores, memory_stores};
use tempfile::TempDir;

use super::support::{Answered, Client, fetch, request};

const GATED: [&str; 3] = ["gated", "other", "secret"];

pub fn gated(id: &str) -> WorkflowDefinition {
    let text = format!(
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
    );
    parse_workflow(&text, "gated.yaml").unwrap()
}

/// An event to append, with the defaults of its schema filled in, as every TypeScript store does.
pub fn event(event_type: &str, run_id: &str, payload: Json) -> OrreryEventInput {
    let event = json!({
        "id": "evt",
        "seq": 0,
        "at": "2026-01-01T00:00:00.000Z",
        "type": event_type,
        "runId": run_id,
        "payload": payload,
    });
    let event: OrreryEvent = ORRERY_EVENT_SCHEMA.read(&event).expect("an event of this type");
    OrreryEventInput::new(event.run_id, event.payload)
}

pub struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("this test opens no agent"))
    }
}

/// An engine over `stores` that has no workflows and no agents. From packages/daemon/test/fixture.ts.
pub fn empty_engine(stores: Stores, clock: Rc<dyn Clock>) -> Rc<Engine> {
    let agents = AgentRegistry::new(clock.clone());
    empty_engine_with(stores, clock, agents)
}

/// The same with these agents.
pub fn empty_engine_with(stores: Stores, clock: Rc<dyn Clock>, agents: AgentRegistry) -> Rc<Engine> {
    let mut options = OrchestratorOptions::new(
        stores,
        Rc::new(agents),
        Rc::new(WorkflowRegistry::default()),
        Rc::new(TemplateRegistry::default()),
        Rc::new(NoAgents),
    );
    options.clock = Some(clock);
    Engine::new(options)
}

/// A daemon over an engine, with its owner's token.
pub struct Served {
    pub daemon: DaemonHandle,
    pub token: String,
}

impl Served {
    /// `change` adds what this daemon answers from beside the engine's runs.
    pub async fn new(engine: Rc<Engine>, principal: &str, change: impl FnOnce(&mut MethodSources)) -> Self {
        let credentials = Rc::new(CredentialStore::in_memory().unwrap());
        let token = issue(&credentials, principal, PresetName::Owner).await.token;
        let orchestrator: Rc<dyn OrchestratorControl> = engine;
        let reads = Rc::new(ReadModel::new(orchestrator.clone(), None));
        let feed = EngineSource::new(orchestrator.clone());
        let capabilities = vec![
            DaemonCapability::RunsRead,
            DaemonCapability::RunsControl,
            DaemonCapability::RunsSubscribe,
        ];
        let mut sources = MethodSources::new("integration", capabilities);
        sources.reads = Some(reads.clone());
        sources.control = Some(Rc::new(ControlModel::new(ControlModelOptions {
            orchestrator,
            reads,
            generations: None,
            permissions_file: None,
            config: None,
            clock: None,
        })));
        sources.source = Some(feed.clone());
        change(&mut sources);
        let auth = TokenAuthOptions::new(credentials, OwnershipStore::in_memory(), feed);
        let options = DaemonOptions::new(sources, DaemonAuthOptions::Token(auth));
        Served {
            daemon: start_daemon(options).await.unwrap(),
            token,
        }
    }

    pub async fn rpc(&self, method: &str, params: Json) -> Json {
        post(&self.daemon, Some(&self.token), method, params, &[]).await.json()
    }

    /// A client that sends its token as a subprotocol, as a browser has to.
    pub async fn socket(&self) -> Client {
        let offered = format!("orrery.v1, orrery.bearer.{}", self.token);
        Client::open_with(&self.daemon, &[("sec-websocket-protocol", &offered)]).await
    }
}

/// What a test changes before the daemon starts.
#[derive(Default)]
pub struct Extra {
    /// What everything reads, in place of stores in memory.
    pub stores: Option<Stores>,
    pub credentials: Option<CredentialStore>,
    pub revalidate_ms: Option<u64>,
    /// Put around the event store that everything reads.
    pub events: Option<Box<dyn FnOnce(Rc<dyn EventStore>) -> Rc<dyn EventStore>>>,
    /// Answer in place of the daemon's own.
    pub methods: MethodTable,
    pub options: Option<ChangeOptions>,
    pub work: Work,
}

/// Where the runs work, on which hosts, and what the read model is told of it (#2539).
#[derive(Default)]
pub struct Work {
    pub cwd: Option<String>,
    pub hosts: Vec<Rc<dyn AgentHost>>,
    /// In place of one that gives every run `cwd`.
    pub provider: Option<Rc<dyn WorkspaceProvider>>,
    pub files: Option<WorkspaceFileOptions>,
}

/// What else a test gives the daemon: a workspace, devices, operator sources.
pub type ChangeOptions = Box<dyn FnOnce(&Stores, &Rc<ReadModel>, &mut DaemonOptions)>;

pub struct Tokens {
    pub owner: String,
    pub alice: String,
    pub bob: String,
    pub viewer: String,
    pub narrow: String,
    pub runs_only: String,
}

impl Tokens {
    pub fn all(&self) -> [&str; 6] {
        [
            &self.owner,
            &self.alice,
            &self.bob,
            &self.viewer,
            &self.narrow,
            &self.runs_only,
        ]
    }
}

/// The ids of the credentials that a test names.
pub struct Ids {
    pub alice: String,
}

/// One of each for alice's and bob's parked runs, and for the run nobody owns.
pub struct PerRun {
    pub alice: String,
    pub bob: String,
    pub legacy: String,
}

pub struct Harness {
    pub daemon: DaemonHandle,
    pub clock: FakeClock,
    pub stores: Stores,
    pub orchestrator: Rc<dyn OrchestratorControl>,
    /// The same, for what only an engine does.
    pub engine: Rc<Engine>,
    pub credentials: Rc<CredentialStore>,
    pub ownership: OwnershipStore,
    pub audit: Rc<MemoryAuditSink>,
    pub tokens: Tokens,
    pub ids: Ids,
    pub runs: PerRun,
    /// The open gate in each run.
    pub gates: PerRun,
    _config: TempDir,
}

/// A scope over every workflow.
fn every_workflow(runs: RunScope) -> ResourceScope {
    ResourceScope {
        workflows: Grant::All,
        runs,
        plans: None,
    }
}

pub async fn issue(credentials: &CredentialStore, principal: &str, preset: PresetName) -> Issued {
    let options = IssueOptions {
        principal: principal.to_owned(),
        preset: Some(preset),
        ..IssueOptions::default()
    };
    credentials.issue(options).await.unwrap()
}

/// A credential with `permissions` over every workflow.
pub async fn issue_only(
    credentials: &CredentialStore,
    principal: &str,
    permissions: &[Permission],
    runs: RunScope,
) -> Issued {
    let options = IssueOptions {
        principal: principal.to_owned(),
        permissions: Some(permissions.to_vec()),
        scope: Some(every_workflow(runs)),
        ..IssueOptions::default()
    };
    credentials.issue(options).await.unwrap()
}

/// Changes one credential's record in the store's file, as another process that shares the file would.
pub fn rewrite_credential(file: &Path, id: &str, change: impl FnOnce(&mut Json)) {
    let mut stored = parse(&std::fs::read_to_string(file).unwrap()).unwrap();
    let mut records = stored["credentials"].as_array_mut().unwrap().iter_mut();
    change(records.find(|record| record["id"] == json!(id)).unwrap());
    write_private_file(file, &(stringify(&stored) + "\n")).unwrap();
}

pub async fn harness() -> Harness {
    harness_with(Extra::default()).await
}

pub async fn harness_with(extra: Extra) -> Harness {
    let clock = FakeClock::new();
    let shared: Rc<dyn Clock> = Rc::new(clock.clone());
    let mut stores = extra.stores.unwrap_or_else(|| memory_stores(Some(shared.clone())));
    if let Some(around) = extra.events {
        stores.events = around(stores.events);
    }
    let mut workflows = WorkflowRegistry::default();
    for id in GATED {
        workflows.register(gated(id));
    }
    let work = extra.work;
    let agents = AgentRegistry::new(shared.clone());
    for host in work.hosts {
        agents.add_host(host).unwrap();
    }
    let mut options = OrchestratorOptions::new(
        stores.clone(),
        Rc::new(agents),
        Rc::new(workflows),
        Rc::new(TemplateRegistry::default()),
        Rc::new(NoAgents),
    );
    options.clock = Some(shared.clone());
    options.lease.ttl_ms = Some(120_000);
    options.human_input = Some(Rc::new(PausingHumanInput));
    options.workspace_provider = Some(work.provider.unwrap_or_else(|| {
        let cwd = work.cwd.as_deref().unwrap_or("/tmp");
        Rc::new(LocalWorkspaceProvider::new(cwd))
    }));
    let own_engine = Engine::new(options);
    let orchestrator: Rc<dyn OrchestratorControl> = own_engine.clone();

    let directory = TempDir::new().unwrap();
    let config = ConfigModel::new(ConfigModelOptions {
        config_dir: directory.path().to_str().unwrap().to_owned(),
        generations: None,
        config_file: None,
        permissions_file: None,
        clock: None,
    });
    let reads = ReadModel::new(orchestrator.clone(), None);
    let reads = Rc::new(match work.files {
        Some(files) => reads.with_workspace_files(files),
        None => reads,
    });
    let control = Rc::new(ControlModel::new(ControlModelOptions {
        orchestrator: orchestrator.clone(),
        reads: reads.clone(),
        generations: None,
        permissions_file: None,
        config: Some(config.clone()),
        clock: None,
    }));

    let credentials = extra
        .credentials
        .unwrap_or_else(|| CredentialStore::in_memory().unwrap());
    let credentials = Rc::new(credentials);
    let ownership = OwnershipStore::in_memory();
    let audit = Rc::new(MemoryAuditSink::default());
    let owner = issue(&credentials, "owner", PresetName::Owner).await;
    let alice = issue(&credentials, "alice", PresetName::Client).await;
    let bob = issue(&credentials, "bob", PresetName::Client).await;
    let viewer = issue(&credentials, "viewer", PresetName::Viewer).await;
    let narrow = IssueOptions {
        principal: "narrow".to_owned(),
        preset: Some(PresetName::Client),
        scope: Some(ResourceScope {
            workflows: Grant::Only(vec!["gated".to_owned()]),
            ..every_workflow(RunScope::Owned)
        }),
        ..IssueOptions::default()
    };
    let narrow = credentials.issue(narrow).await.unwrap();
    let runs_only = issue_only(&credentials, "alice", &[Permission::RunsRead], RunScope::Owned).await;

    let engine = EngineSource::new(orchestrator.clone());
    let capabilities = vec![
        DaemonCapability::RunsRead,
        DaemonCapability::RunsSubscribe,
        DaemonCapability::RunsControl,
    ];
    let sources = || {
        let mut sources = MethodSources::new("0.0.0-security", capabilities.clone());
        sources.store_dir = Some("/srv/store".to_owned());
        sources.deployment = Some(from_value(deployment()).unwrap());
        sources.reads = Some(reads.clone());
        sources.control = Some(control.clone());
        sources.config = Some(config.clone());
        sources.source = Some(engine.clone());
        sources
    };
    let auth = DaemonAuthOptions::Token(TokenAuthOptions {
        audit: Some(audit.clone()),
        revalidate_ms: extra.revalidate_ms,
        ..TokenAuthOptions::new(credentials.clone(), ownership.clone(), engine.clone())
    });
    let mut options = DaemonOptions::new(sources(), auth);
    if !extra.methods.is_empty() {
        let mut methods = methods_for(&Rc::new(sources()));
        methods.extend(extra.methods);
        options.methods = Some(methods);
    }
    if let Some(change) = extra.options {
        change(&stores, &reads, &mut options);
    }
    let daemon = start_daemon(options).await.unwrap();

    let alice_run = started(&daemon, &alice.token, "gated").await;
    let bob_run = started(&daemon, &bob.token, "gated").await;
    let direct = StartRunOptions {
        workflow_id: Some("other".to_owned()),
        ..StartRunOptions::default()
    };
    let legacy = orchestrator.start_run(direct, None).await.unwrap();
    orchestrator.run(&legacy).await.unwrap();
    let gates = PerRun {
        alice: gate_of(&*orchestrator, &alice_run).await,
        bob: gate_of(&*orchestrator, &bob_run).await,
        legacy: gate_of(&*orchestrator, &legacy).await,
    };

    Harness {
        daemon,
        clock,
        stores,
        orchestrator,
        engine: own_engine,
        credentials,
        ownership,
        audit,
        tokens: Tokens {
            owner: owner.token,
            alice: alice.token,
            bob: bob.token,
            viewer: viewer.token,
            narrow: narrow.token,
            runs_only: runs_only.token,
        },
        ids: Ids {
            alice: alice.credential.id,
        },
        runs: PerRun {
            alice: alice_run,
            bob: bob_run,
            legacy,
        },
        gates,
        _config: directory,
    }
}

/// How this daemon says it was installed.
pub fn deployment() -> Json {
    json!({
        "kind": "managed",
        "adapter": "/opt/orrery/orrery-release.py",
        "manifest": "/etc/orrery/deployment.json",
        "ring": "preview",
    })
}

async fn started(daemon: &DaemonHandle, token: &str, workflow_id: &str) -> String {
    let answered = post(
        daemon,
        Some(token),
        "runs.start",
        json!({ "workflowId": workflow_id }),
        &[],
    )
    .await;
    let body = answered.json();
    assert_eq!(body["ok"], json!(true), "runs.start failed: {body:?}");
    body["result"]["runId"].as_str().unwrap().to_owned()
}

/// The question that `run_id` waits for.
pub async fn gate_of(orchestrator: &dyn OrchestratorControl, run_id: &str) -> String {
    orchestrator.pending_inputs(Some(run_id), None).await.unwrap()[0]
        .id
        .clone()
}

/// `POST /rpc`, with request id 7.
async fn post(
    daemon: &DaemonHandle,
    token: Option<&str>,
    method: &str,
    params: Json,
    headers: &[(&str, &str)],
) -> Answered {
    let bearer = token.map(|token| format!("Bearer {token}"));
    let mut all = vec![("content-type", "application/json")];
    all.extend(bearer.as_deref().map(|bearer| ("authorization", bearer)));
    all.extend(headers);
    let body = stringify(&request(7, method, params));
    fetch(daemon, Method::POST, "/rpc", &all, &body).await
}

impl Harness {
    pub async fn send(&self, token: Option<&str>, method: &str, params: Json, headers: &[(&str, &str)]) -> Answered {
        post(&self.daemon, token, method, params, headers).await
    }

    /// The envelope that answers `method`.
    pub async fn rpc(&self, token: &str, method: &str, params: Json) -> Json {
        self.send(Some(token), method, params, &[]).await.json()
    }

    pub async fn status_of(&self, run_id: &str) -> RunStatus {
        self.orchestrator.get_state(run_id).await.unwrap().run.status
    }

    /// Append an event straight to the store, and get its `seq`.
    pub async fn append(&self, event_type: &str, run_id: &str, payload: Json) -> i64 {
        let input = event(event_type, run_id, payload);
        self.stores.events.append(input).await.unwrap().seq
    }

    /// The audit log, as it is written.
    pub fn audited(&self) -> Vec<Json> {
        let records = self.audit.records.borrow();
        records.iter().map(to_value).collect()
    }

    pub fn clock_now(&self) -> String {
        self.clock.iso_now()
    }

    pub async fn close(&self) {
        self.daemon.close().await.unwrap();
    }

    /// An artifact in `run_id`, put straight into the store.
    pub async fn put_artifact(&self, id: &str, run_id: &str, body: &str) {
        let artifact = json!({
            "id": id,
            "kind": "spec",
            "name": "spec",
            "path": format!("/tmp/{id}.md"),
            "mediaType": "text/markdown",
            "contentHash": sha256(body),
            "size": body.len(),
            "version": 1,
            "producedBy": { "runId": run_id, "stepRunId": format!("{run_id}-step"), "agentId": "claude" },
            "parents": [],
            "data": {},
            "createdAt": "1970-01-01T00:00:00.000Z",
        });
        let artifact = from_value(artifact).unwrap();
        let content = body.as_bytes().to_vec();
        self.stores.artifacts.put(artifact, content).await.unwrap();
    }

    /// Real JSON-object artifact, including the parsed data carried by `artifact.recorded`.
    pub async fn record_json_artifact(&self, id: &str) -> i64 {
        let data = json!({ "secret": "private-json-value" });
        let body = stringify(&data);
        let artifact = json!({
            "id": id,
            "kind": "report",
            "name": "report",
            "path": format!("/tmp/{id}.json"),
            "mediaType": "application/json",
            "contentHash": sha256(&body),
            "size": 30,
            "version": 1,
            "producedBy": { "runId": self.runs.alice, "stepRunId": "artifact-step" },
            "parents": [],
            "data": data,
            "createdAt": self.clock.iso_now(),
        });
        let stored = from_value(artifact.clone()).unwrap();
        self.stores.artifacts.put(stored, body.into_bytes()).await.unwrap();
        let payload = json!({ "stepRunId": "artifact-step", "artifact": artifact });
        self.append("artifact.recorded", &self.runs.alice, payload).await
    }

    /// Attach a real artifact to alice's pending gate, so `inputs.list` must project its metadata.
    pub async fn record_gate_artifact(&self, id: &str) {
        self.record_json_artifact(id).await;
        let run_id = &self.runs.alice;
        let waiting = self.orchestrator.pending_inputs(Some(run_id), None).await.unwrap();
        let gate = waiting.iter().find(|input| input.id == self.gates.alice).unwrap();
        let payload = json!({ "stepRunId": gate.step_run_id, "artifactIds": [id] });
        self.append("step.inputs", run_id, payload).await;
    }
}

/// `inputs.list` as answered to a caller that reads artifacts, and to one of the same `runs` that does
/// not: the second is the first without a trace of the artifact that [`Harness::record_gate_artifact`]
/// put at alice's gate.
pub fn assert_gate_metadata_withheld(h: &Harness, runs: RunScope, positive: &Json, negative: &Json) {
    assert_eq!(positive["ok"], json!(true));
    let result = &positive["result"];
    let waiting = match runs {
        RunScope::Owned => 1,
        RunScope::All => 3,
    };
    assert_eq!(result["waiting"], json!(waiting));
    let inputs = result["inputs"].as_array().unwrap();
    let mine = inputs.iter().find(|input| input["id"] == json!(h.gates.alice)).unwrap();
    let shown = mine["artifacts"].as_array().unwrap();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0]["id"], json!("gate-secret"));
    assert_eq!(shown[0]["name"], json!("report"));
    assert_eq!(shown[0]["path"], json!("/tmp/gate-secret.json"));
    assert_eq!(shown[0]["mediaType"], json!("application/json"));
    assert_eq!(shown[0]["size"], json!(30));

    assert_eq!(negative["ok"], json!(true));
    let mut without = result.clone();
    for input in without["inputs"].as_array_mut().unwrap() {
        input["artifacts"] = json!([]);
    }
    assert_eq!(negative["result"], without);
    assert!(!stringify(&negative["result"]).contains("gate-secret"));
}
