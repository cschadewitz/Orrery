//! Production revision sources cross real authenticated transports without exposing protected journal
//! fields. From packages/daemon/test/revision-production-transport.test.ts.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_admission::admission_retry::RegisteredRetryClaims;
use orrery_admission::revision::input::{
    BoundaryStatus, RevisionBoundary, RevisionHandoffState, RevisionInputServices, RevisionJournal, RevisionRecord,
    RevisionServiceOptions, RevisionWork, with_run,
};
use orrery_admission::revision::runtime::{RevisionRuntime, RevisionRuntimeOptions};
use orrery_admission::revision::seam::RevisionStepRuntime as _;
use orrery_auth::credentials::{CredentialStore, IssueOptions, Issued};
use orrery_auth::daemon_identity::create_daemon_identity;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Grant, PresetName, ResourceScope, RunScope};
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, EngineSource, Permission};
use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Result, Work, json, silent_logger, system_clock};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_control::execution_runtime::{DaemonExecutionRuntime, ExecutionRuntimeOptions};
use orrery_core::events::reduce_run;
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::{parse_workflow, workflow_revision};
use orrery_engine::orchestrator::{Orchestrator as Engine, OrchestratorOptions};
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::admission_retry::*;
use orrery_model::revision_input::RevisionState;
use orrery_model::{
    GateOption, MutationActor, OrreryEvent, OrreryEventInput, OrreryEventPayload, RevisionCapabilityPayload, RunState,
    WorkflowDefinition,
};
use orrery_protocol::{
    DaemonCapability, INPUTS_LIST_PARAMS_SCHEMA, PENDING_REVISIONS_DISCOVERY_SCHEMA, PROTOCOL_VERSION,
};
use orrery_reads::ReadModel;
use orrery_run::human_input::{HumanInputKind, HumanInputQuery};
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_run::run_context::{RunContext, RunContextDeps, WorkItemProjectionSink};
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, OperatorSources, RevisionSources, start_daemon};
use orrery_store::admission_retry_store::{FileRetryClaimStore, RetryClaimStoreOptions};
use orrery_store::{LeaseRequest, Stores, execution_events, file_stores};
use orrery_sys::crypto::random_uuid;
use orrery_testkit::assert_includes;
use tempfile::TempDir;
use tokio_tungstenite::tungstenite::Message;

use super::input_revision_restriction::append;
use super::security_harness::{issue, rewrite_credential};
use super::support::{Client, loopback, request, run};
use super::transports::{BOTH, Calls, Transport, refusal, result};
use super::watched_stores::{Held, Watch, Watched, watch};
use super::workspace_app::NoAgents;

const REQUIRED: [Permission; 3] = [Permission::RunsRead, Permission::InputsAnswer, Permission::RunsControl];
const REVISION_METHODS: [&str; 3] = ["inputs.revise", "inputs.revisionPending", "inputs.replaceRevision"];
const WORKSPACE: &str = "eb09f154-67b9-42f7-9f58-36c919e9d3d3";

const REVISE: &str = "
id: revise
name: Revise
version: '1'
start: gate
nodes:
  gate:
    type: gate
    question: Continue?
    options: [changes, done]
    revision:
      actionId: changes
      destinationNodeId: agent
      payload: {kind: text, maxBytes: 1024}
      composition: replace-revision-slot
  agent: {type: agent, agent: worker, prompt: Original}
  end: {type: end}
edges:
  - {from: gate, to: agent, when: \"choice == 'changes'\"}
  - {from: gate, to: end, when: \"choice == 'done'\"}
  - {from: agent, to: end}
";

fn definition() -> WorkflowDefinition {
    parse_workflow(REVISE, "revise.yaml").unwrap()
}

type Answer = Rc<dyn Fn() -> Result<Vec<RevisionBoundary>>>;

/// `readBoundaries` of the daemon, which a test may answer for.
#[derive(Default)]
struct Boundaries {
    /// `mockRejectedValueOnce`
    failures: RefCell<VecDeque<OrreryError>>,
    /// `mockResolvedValue` and `mockRejectedValue`
    answer: RefCell<Option<Answer>>,
    /// After the boundaries were read, and before the daemon hears of them.
    read: Watch,
    /// The runs it was asked for.
    asked: RefCell<Vec<String>>,
}

impl Boundaries {
    fn answer(&self, answer: impl Fn() -> Result<Vec<RevisionBoundary>> + 'static) {
        self.answer.replace(Some(Rc::new(answer)));
    }

    async fn of(&self, revisions: &RevisionRuntime, run_id: &str) -> Result<Vec<RevisionBoundary>> {
        self.asked.borrow_mut().push(run_id.to_owned());
        if let Some(failure) = self.failures.borrow_mut().pop_front() {
            return Err(failure);
        }
        let answer = self.answer.borrow().clone();
        let boundaries = match answer {
            Some(answer) => answer(),
            None => revisions.read_boundaries(run_id).await,
        };
        self.read.called().await?;
        boundaries
    }
}

/// The claims on disk, and how often one was asked for.
struct Claims {
    own: FileRetryClaimStore,
    claimed: Cell<usize>,
}

#[async_trait(?Send)]
impl RetryClaimStore for Claims {
    async fn claim(
        &self,
        scope: &RetryScope,
        key: Option<&str>,
        command: Json,
        canonical: &str,
        validate_fresh: Option<FreshValidation<'_>>,
    ) -> Result<RetryClaim> {
        self.claimed.set(self.claimed.get() + 1);
        self.own.claim(scope, key, command, canonical, validate_fresh).await
    }
    async fn read(&self, operation_id: &str) -> Result<Option<RetryRecord>> {
        self.own.read(operation_id).await
    }
    async fn lock(&self, operation_id: &str, action: Work<'_>) -> Result<()> {
        self.own.lock(operation_id, action).await
    }
    async fn write(&self, record: &RetryRecord) -> Result<()> {
        self.own.write(record).await
    }
    async fn batch(&self) -> Result<Vec<String>> {
        self.own.batch().await
    }
    fn finder(&self) -> Option<&dyn RetryClaimFinder> {
        self.own.finder()
    }
    fn tombstones(&self) -> Option<&dyn RetryTombstones> {
        self.own.tombstones()
    }
}

/// A journal of the runtime, and how often the service went to it.
struct Journal {
    own: Rc<dyn RevisionJournal>,
    entered: Cell<usize>,
}

impl Journal {
    fn new(own: Rc<dyn RevisionJournal>) -> Rc<Self> {
        let entered = Cell::new(0);
        Rc::new(Journal { own, entered })
    }
}

#[async_trait(?Send)]
impl RevisionJournal for Journal {
    async fn with_run(&self, run_id: &str, work: RevisionWork<'_>) -> Result<()> {
        self.entered.set(self.entered.get() + 1);
        self.own.with_run(run_id, work).await
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Enabled,
    Missing,
    ReadOnly,
    Loopback,
    NoIdentity,
}

/// One daemon over the directory, with stores and models of its own that it opened from disk.
struct Served {
    stores: Rc<Stores>,
    watched: Watched,
    credentials: Rc<CredentialStore>,
    ownership: OwnershipStore,
    execution: Rc<DaemonExecutionRuntime>,
    revisions: RevisionRuntime,
    journal: Rc<Journal>,
    read_journal: Rc<Journal>,
    claims: Rc<Claims>,
    boundaries: Rc<Boundaries>,
    daemon: DaemonHandle,
}

struct Fixture {
    served: Served,
    directory: TempDir,
    alice: Issued,
    reader: Issued,
    answer_only: Issued,
    control_only: Issued,
    no_read: Issued,
    bob: Issued,
    /// Of the runs `owned` and `child`.
    boundary: RevisionBoundary,
    child: RevisionBoundary,
    params: Json,
}

fn credentials_file(directory: &TempDir) -> PathBuf {
    directory.path().join("credentials.json")
}

async fn serve(directory: &TempDir, mode: Mode) -> Served {
    let store_dir = directory.path().to_str().unwrap();
    let mut stores = file_stores(store_dir, None, None).unwrap();
    let watched = Watched::default();
    watch(&mut stores, &watched);
    let mut workflows = WorkflowRegistry::default();
    workflows.register(definition());
    let engine = Engine::new(OrchestratorOptions::new(
        stores,
        Rc::new(AgentRegistry::new(system_clock())),
        Rc::new(workflows),
        Rc::new(TemplateRegistry::default()),
        Rc::new(NoAgents),
    ));
    let stores = orrery_run::orchestrator::Orchestrator::stores(&*engine).clone();
    let credentials = Rc::new(CredentialStore::open(credentials_file(directory)).unwrap());
    let ownership = OwnershipStore::open(directory.path().join("ownership.json")).unwrap();
    let execution = DaemonExecutionRuntime::new(ExecutionRuntimeOptions {
        instance_id: "revision-transport".to_owned(),
        workspace_id: None,
        orchestrator: engine.clone(),
        credentials: credentials.clone(),
        ownership: ownership.clone(),
        revalidate_ms: None,
    });
    let execution = Rc::new(execution.unwrap());
    let revisions = RevisionRuntime::new(RevisionRuntimeOptions {
        stores: stores.clone(),
        authorize_execution: execution.clone(),
        clock: None,
        stale: None,
    });
    let revisions = revisions.unwrap();
    let claims = FileRetryClaimStore::new(RetryClaimStoreOptions {
        store_dir: store_dir.to_owned(),
        execution: stores.execution.clone(),
        faults: Rc::new(AdmissionRetryFaults),
        limits: None,
        lock_timeout_ms: None,
    });
    let claims = Rc::new(Claims {
        own: claims.unwrap(),
        claimed: Cell::new(0),
    });
    let retries = Rc::new(RegisteredRetryClaims::new(
        claims.clone(),
        Rc::new(AdmissionRetryFaults),
    ));
    let fenced = revisions.fence_retries(retries.clone());
    let (journal, read_journal) = (
        Journal::new(revisions.journal()),
        Journal::new(revisions.read_journal()),
    );
    let options = RevisionServiceOptions {
        journal: journal.clone(),
        read_journal: Some(read_journal.clone()),
        assert_retry_fence: Some(revisions.assert_retry_fence()),
        stale: Rc::new(|| OrreryError::new(ErrorCode::RevisionStale, "stale")),
        now: None,
    };
    let services = Rc::new(RevisionInputServices::new(options, fenced));
    services.register(&retries).unwrap();
    let boundaries = Rc::new(Boundaries::default());
    let reads = Rc::new(ReadModel::new(engine.clone(), None));
    let capabilities = vec![
        DaemonCapability::RunsRead,
        DaemonCapability::RunsSubscribe,
        DaemonCapability::RunsControl,
        DaemonCapability::InputsRevise,
        DaemonCapability::InputsRevisionPending,
        DaemonCapability::InputsReplaceRevision,
    ];
    let source = EngineSource::new(engine.clone());
    let mut sources = MethodSources::new("test", capabilities);
    sources.identity = (mode != Mode::NoIdentity).then(|| create_daemon_identity(WORKSPACE));
    sources.control = (mode != Mode::ReadOnly).then(|| {
        Rc::new(ControlModel::new(ControlModelOptions {
            orchestrator: engine.clone(),
            reads: reads.clone(),
            generations: None,
            permissions_file: None,
            config: None,
            clock: None,
        }))
    });
    sources.reads = Some(reads);
    sources.source = Some(source.clone());
    let (read, own) = (boundaries.clone(), revisions.clone());
    sources.revision_sources = (mode != Mode::Missing).then(|| RevisionSources {
        services,
        read_boundaries: Rc::new(move |run_id| {
            let (read, own) = (read.clone(), own.clone());
            Box::pin(async move { read.of(&own, &run_id).await })
        }),
    });
    let auth = match mode {
        Mode::Loopback => loopback(),
        _ => DaemonAuthOptions::Token(TokenAuthOptions::new(credentials.clone(), ownership.clone(), source)),
    };
    let mut options = DaemonOptions::new(sources, auth);
    options.operator = Some(OperatorSources {
        leases: Some(stores.leases.clone()),
        ..OperatorSources::new(stores.events.clone())
    });
    Served {
        daemon: start_daemon(options).await.unwrap(),
        stores,
        watched,
        credentials,
        ownership,
        execution,
        revisions,
        journal,
        read_journal,
        claims,
        boundaries,
    }
}

struct NoWorkItems;

#[async_trait(?Send)]
impl WorkItemProjectionSink for NoWorkItems {
    async fn project(&self, _: &Stores, _: &RunState, _: &str, _: &str) -> Result<()> {
        Ok(())
    }
}

/// A run parked at the gate, with where a correction of it goes.
async fn declare(served: &Served, run_id: &str, principal: Option<&str>, parent: Option<&str>) -> RevisionBoundary {
    let stores = &served.stores;
    let mut definition = definition();
    if parent.is_some() {
        definition.id = "private-child".to_owned();
    }
    stores.workflows.put(&definition).await.unwrap();
    let mut created = json!({
        "workflowId": definition.id,
        "workflowVersion": definition.version,
        "workflowStored": true,
        "vars": {},
        "workspace": { "hostId": "local", "cwd": "/tmp" },
        "provenance": {
            "configGeneration": "PRIVATE-GENERATION",
            "workflow": {
                "id": definition.id,
                "version": definition.version,
                "revision": workflow_revision(&definition),
            },
            "inputs": [],
            "selections": [],
        },
    });
    if let Some(parent) = parent {
        created["parentRunId"] = json!(parent);
        created["parentStepRunId"] = json!("spawn");
    }
    append(stores, run_id, "run.created", created).await;
    append(stores, run_id, "run.started", json!({})).await;
    if let Some(principal) = principal {
        served.ownership.record(run_id, principal).unwrap();
        served.ownership.flush(run_id).await.unwrap();
    }
    park(served, run_id, Arc::new(definition)).await;
    served.revisions.read_boundaries(run_id).await.unwrap().remove(0)
}

/// Drive the run to its gate under a lease, as its interpreter does.
async fn park(served: &Served, run_id: &str, definition: Arc<WorkflowDefinition>) {
    let stores = &served.stores;
    let read = stores.clone();
    let deps = RunContextDeps {
        stores: stores.clone(),
        clock: system_clock(),
        logger: silent_logger(),
        load_state: Rc::new(move |run_id| {
            let stores = read.clone();
            Box::pin(async move {
                let events = stores.events.read(&run_id).await?;
                reduce_run(&execution_events(events, &*stores.execution).await?)
            })
        }),
        work_items: Rc::new(NoWorkItems),
    };
    let rc = RunContext::load(run_id, definition, deps).await.unwrap();
    let request = LeaseRequest {
        resource: format!("run:{run_id}"),
        holder: random_uuid(),
        ..LeaseRequest::default()
    };
    let lease = stores.leases.acquire(request).await.unwrap();
    rc.lease.replace(Some(lease.clone()));
    let emit = async |kind: &str, payload: Json| {
        let event: OrreryEventInput = from_value(json!({ "runId": run_id, "type": kind, "payload": payload })).unwrap();
        rc.emit(event.payload).await.unwrap();
    };
    let (step, ask) = (format!("{run_id}-gate"), format!("{run_id}-ask"));
    let scheduled = json!({ "stepRunId": step, "nodeId": "gate", "nodeType": "gate", "attempt": 1 });
    emit("step.scheduled", scheduled).await;
    emit("step.started", json!({ "stepRunId": step, "inputArtifactIds": [] })).await;
    let options = [("changes", "Changes"), ("done", "Done")];
    let query = HumanInputQuery {
        run_id: run_id.to_owned(),
        step_run_id: step.clone(),
        request_id: ask,
        kind: HumanInputKind::Decision,
        question: "Continue?".to_owned(),
        options: options
            .map(|(id, label)| GateOption::new(id.to_owned(), label.to_owned()))
            .to_vec(),
        permission_options: None,
        elicitation: None,
        needs_person: false,
        context: JsonObject::new(),
        presentation: RefCell::default(),
        signal: None,
        answer_note: RefCell::default(),
        live: RefCell::default(),
        on_note: None,
    };
    let requested = json!({
        "requestId": query.request_id,
        "stepRunId": step,
        "kind": "decision",
        "question": query.question,
        "options": query.options,
        "context": {},
    });
    emit("human.requested", requested).await;
    let gate = rc.state.borrow().steps[&step].clone();
    let declare_revision = served.revisions.for_step(&rc, &gate).declare_revision;
    declare_revision.expect("a gate that takes corrections")(Rc::new(query))
        .await
        .unwrap();
    emit("step.waiting", json!({ "stepRunId": step, "on": "human" })).await;
    emit("run.paused", json!({})).await;
    stores.leases.release(&lease).await.unwrap();
}

async fn fixture() -> Fixture {
    fixture_in(Mode::Enabled).await
}

async fn fixture_in(mode: Mode) -> Fixture {
    let directory = TempDir::new().unwrap();
    let served = serve(&directory, mode).await;
    let credentials = &served.credentials;
    let grants = async |principal: &str, permissions: &[Permission]| {
        let options = IssueOptions {
            principal: principal.to_owned(),
            permissions: Some(permissions.to_vec()),
            scope: Some(ResourceScope {
                workflows: Grant::Only(vec!["revise".to_owned()]),
                runs: RunScope::Owned,
                plans: None,
            }),
            ..IssueOptions::default()
        };
        credentials.issue(options).await.unwrap()
    };
    let alice = grants("alice", &REQUIRED).await;
    issue(credentials, "owner", PresetName::Owner).await;
    let reader = grants("alice", &[Permission::RunsRead]).await;
    let answer_only = grants("alice", &[Permission::RunsRead, Permission::InputsAnswer]).await;
    let control_only = grants("alice", &[Permission::RunsRead, Permission::RunsControl]).await;
    let no_read = grants("alice", &[Permission::InputsAnswer, Permission::RunsControl]).await;
    let bob = grants("bob", &REQUIRED).await;
    let boundary = declare(&served, "owned", Some("alice"), None).await;
    declare(&served, "unowned", Some("bob"), None).await;
    declare(&served, "legacy", None, None).await;
    let child = declare(&served, "child", None, Some("owned")).await;
    let params = json!({
        "command": {
            "target": boundary.target,
            "actionId": "changes",
            "payload": { "kind": "text", "text": "PRIVATE CORRECTION" },
        },
        "retry": { "idempotencyKey": "same-revision" },
    });
    Fixture {
        served,
        directory,
        alice,
        reader,
        answer_only,
        control_only,
        no_read,
        bob,
        boundary,
        child,
        params,
    }
}

/// What a pending revision is asked for by.
fn pending_target(accepted: &Json) -> Json {
    let receipt = &accepted["result"];
    json!({
        "runId": "owned",
        "revisionId": receipt["revisionId"],
        "destinationId": receipt["target"]["destinationId"],
        "attemptId": receipt["attemptId"],
    })
}

fn replacement(accepted: &Json) -> Json {
    json!({
        "target": pending_target(accepted),
        "expectedRevision": accepted["result"]["expectedRevision"],
        "payload": { "kind": "text", "text": "PRIVATE REPLACEMENT" },
    })
}

#[track_caller]
fn resolved(accepted: Json) -> Json {
    assert_eq!(accepted["state"], json!("resolved"), "{accepted:?}");
    accepted
}

fn replay_of(accepted: &Json) -> Json {
    let mut replay = accepted.clone();
    replay["replayed"] = json!(true);
    replay
}

fn owned() -> Json {
    json!({ "runId": "owned" })
}

fn moved() -> OrreryError {
    let details = json!({ "reason": "observation-changed" });
    OrreryError::new(ErrorCode::RunState, "Event observation history changed").with_details(details)
}

impl Fixture {
    async fn open(&self, transport: Transport, credential: &Issued) -> Calls<'_> {
        transport.open(&self.served.daemon, &credential.token).await
    }

    async fn ok_as(&self, credential: &Issued, method: &str, params: &Json) -> Json {
        self.open(Transport::Http, credential).await.ok(method, params).await
    }

    async fn ok(&self, method: &str, params: &Json) -> Json {
        self.ok_as(&self.alice, method, params).await
    }

    /// The code that a call over HTTP is refused with.
    async fn refused_as(&self, credential: &Issued, method: &str, params: &Json) -> Json {
        let mut calls = self.open(Transport::Http, credential).await;
        calls.refused(method, params).await["code"].clone()
    }

    async fn refused(&self, method: &str, params: &Json) -> Json {
        self.refused_as(&self.alice, method, params).await
    }

    async fn revise(&self) -> Json {
        resolved(self.ok("inputs.revise", &self.params).await)
    }

    /// Revoke the caller's credential.
    async fn revoke(&self) {
        assert!(self.served.credentials.revoke(&self.alice.credential.id).await.unwrap());
    }

    /// Revoke it at the next call of `hook`.
    fn revoke_at(&self, hook: &Watch) {
        let (credentials, id) = (self.served.credentials.clone(), self.alice.credential.id.clone());
        hook.once(move || async move { credentials.revoke(&id).await.map(drop) });
    }

    fn change_grants(&self, permissions: &[Permission]) {
        let names: Vec<_> = permissions.iter().map(|permission| permission.as_str()).collect();
        let file = credentials_file(&self.directory);
        rewrite_credential(&file, &self.alice.credential.id, |record| {
            record["permissions"] = json!(names)
        });
    }

    fn log_file(&self) -> PathBuf {
        self.directory.path().join("runs").join("owned.jsonl")
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.log_file()).unwrap()
    }

    async fn events(&self) -> Vec<OrreryEvent> {
        self.served.stores.events.read("owned").await.unwrap()
    }

    /// How many corrections of the run answered its gate.
    async fn decisions(&self) -> usize {
        let decided = |event: &&OrreryEvent| matches!(&event.payload, OrreryEventPayload::RevisionRecorded(recorded) if recorded.decision.is_some());
        self.events().await.iter().filter(decided).count()
    }

    fn asked(&self) -> Vec<String> {
        let mut asked = self.served.boundaries.asked.borrow().clone();
        asked.sort();
        asked
    }

    async fn lease(&self, holder: &str) -> orrery_store::Lease {
        let request = LeaseRequest {
            resource: "run:owned".to_owned(),
            holder: holder.to_owned(),
            ..LeaseRequest::default()
        };
        self.served.stores.leases.acquire(request).await.unwrap()
    }

    async fn close(&self) {
        self.served.daemon.close().await.unwrap();
        self.served.execution.close();
    }
}

fn hello() -> Json {
    json!({ "protocol": PROTOCOL_VERSION, "client": "revision-transport-test" })
}

fn has(list: &Json, item: &str) -> bool {
    list.as_array().unwrap().contains(&json!(item))
}

fn length(list: &Json) -> usize {
    list.as_array().unwrap().len()
}

#[test]
fn omits_revision_methods_without_a_real_authenticated_writable_composition() {
    for mode in [Mode::Missing, Mode::ReadOnly, Mode::Loopback, Mode::NoIdentity] {
        run(async {
            let f = fixture_in(mode).await;
            let hello = f.ok("hello", &hello()).await;
            for method in REVISION_METHODS {
                assert!(!has(&hello["methods"], method), "{method} with {mode:?}");
                assert!(!has(&hello["capabilities"], method), "{method} with {mode:?}");
                let refused = f.refused(method, &json!({})).await;
                assert_eq!(refused, json!("PROTOCOL_METHOD"), "{method} with {mode:?}");
            }
            if has(&hello["methods"], "operator.discover") {
                let discovery = f.ok("operator.discover", &json!({})).await;
                for method in REVISION_METHODS {
                    assert!(!has(&discovery["operations"], method), "{method} with {mode:?}");
                }
            }
            let page = f.ok("inputs.list", &json!({})).await;
            for input in page["inputs"].as_array().unwrap() {
                assert!(input.get("revision").is_none(), "{input:?}");
            }
            assert_eq!(f.asked(), [] as [&str; 0]);
            f.close().await;
        });
    }
}

#[test]
fn discovers_and_projects_only_safe_boundaries_of_owned_roots() {
    for transport in BOTH {
        run(async {
            let f = fixture().await;
            let mut calls = f.open(transport, &f.alice).await;
            let hello = calls.ok("hello", &hello()).await;
            for method in REVISION_METHODS {
                assert!(has(&hello["methods"], method), "{method}");
                assert!(has(&hello["capabilities"], method), "{method}");
            }
            let discovery = calls.ok("operator.discover", &json!({})).await;
            for method in REVISION_METHODS {
                assert!(has(&discovery["operations"], method), "{method}");
            }
            assert_eq!(discovery["principalId"], json!("alice"));
            let page = calls.ok("inputs.list", &json!({})).await;
            let inputs = page["inputs"].as_array().unwrap();
            let mut runs: Vec<_> = inputs.iter().map(|input| input["runId"].as_str().unwrap()).collect();
            runs.sort_unstable();
            assert_eq!(runs, ["child", "owned"]);
            assert_eq!(page["waiting"], json!(2));
            for input in inputs {
                let boundary = if input["runId"] == json!("owned") {
                    &f.boundary
                } else {
                    &f.child
                };
                let expected = json!({
                    "target": boundary.target,
                    "capability": f.boundary.capability,
                    "destinationDescription": "agent",
                });
                assert_eq!(input["revision"], expected);
            }
            let serialized = stringify(&page);
            for secret in [
                "PRIVATE-GENERATION",
                "PRIVATE-WORKFLOW-REVISION",
                "attemptId",
                "generationId",
                "provenance",
                "currentRevisionId",
                "unowned-ask",
                "legacy-ask",
            ] {
                assert!(!serialized.contains(secret), "{secret}");
            }
            assert_eq!(f.asked(), ["child", "owned"]);
            let unowned = calls.ok("inputs.list", &json!({ "runId": "unowned" })).await;
            assert_includes(&unowned, json!({ "inputs": [], "waiting": 0 }));
            drop(calls);
            f.close().await;
        });
    }
}

#[test]
fn authenticates_before_mutation_schemas_and_hides_the_projection_without_both_grants() {
    for transport in BOTH {
        run(async {
            let f = fixture().await;
            let invalid = json!({ "deliberately": "invalid" });
            for credential in [&f.reader, &f.answer_only, &f.control_only] {
                let mut calls = f.open(transport, credential).await;
                let hello = calls.ok("hello", &hello()).await;
                for method in ["inputs.revise", "inputs.replaceRevision"] {
                    assert!(!has(&hello["methods"], method), "{method}");
                    assert!(!has(&hello["capabilities"], method), "{method}");
                    let refused = calls.refused(method, &invalid).await;
                    assert_eq!(refused["code"], json!("AUTH_FORBIDDEN"), "{method}");
                }
                assert!(has(&hello["methods"], "inputs.revisionPending"));
                let discovery = calls.ok("operator.discover", &json!({})).await;
                for method in ["inputs.revise", "inputs.replaceRevision"] {
                    assert!(!has(&discovery["operations"], method), "{method}");
                }
                let page = calls.ok("inputs.list", &json!({})).await;
                assert_eq!(length(&page["inputs"]), 2);
                for input in page["inputs"].as_array().unwrap() {
                    assert!(input.get("revision").is_none(), "{input:?}");
                }
            }
            assert_eq!(f.asked(), [] as [&str; 0]);
            let mut allowed = f.open(transport, &f.alice).await;
            let refused = allowed.refused("inputs.revise", &invalid).await;
            assert_eq!(refused["code"], json!("PROTOCOL_MESSAGE"));
            let refused = f.refused_as(&f.no_read, "inputs.list", &json!({})).await;
            assert_eq!(refused, json!("AUTH_FORBIDDEN"));
            drop(allowed);
            f.close().await;
        });
    }
}

#[test]
fn commits_and_replays_through_real_protected_claims_then_rechecks_current_authority() {
    for transport in BOTH {
        run(async {
            let f = fixture().await;
            let mut calls = f.open(transport, &f.alice).await;
            let first = resolved(calls.ok("inputs.revise", &f.params).await);
            assert_eq!(first["replayed"], json!(false));
            let revision_id = first["result"]["revisionId"].as_str().unwrap();
            let journal = f.served.revisions.journal();
            let record = with_run(&*journal, "owned", async |tx| tx.record(revision_id).await);
            let actor = MutationActor {
                principal_id: "alice".to_owned(),
                credential_id: Some(f.alice.credential.id.clone()),
                via: None,
            };
            assert_eq!(record.await.unwrap().unwrap().provenance.actor, actor);
            let replay = replay_of(&first);
            assert_eq!(calls.ok("inputs.revise", &f.params).await, replay);
            let mut alternate = f.open(transport.other(), &f.alice).await;
            assert_eq!(alternate.ok("inputs.revise", &f.params).await, replay);
            let target = json!({ "target": pending_target(&first) });
            let pending = calls.ok("inputs.revisionPending", &target).await;
            let correction = json!({ "kind": "text", "text": "PRIVATE CORRECTION" });
            assert_includes(&pending, json!({ "payload": correction, "replacementAllowed": true }));
            let public = f.ok_as(&f.reader, "inputs.revisionPending", &target).await;
            assert!(public.get("payload").is_none());
            assert_eq!(public["replacementAllowed"], json!(false));
            let refused = f.refused_as(&f.bob, "inputs.revisionPending", &target).await;
            assert_eq!(refused, json!("RUN_NOT_FOUND"));
            let before = f.log();
            assert!(!before.contains("PRIVATE CORRECTION"));
            assert_eq!(f.decisions().await, 1);
            f.change_grants(&[Permission::RunsRead, Permission::InputsAnswer]);
            let refused = calls.refused("inputs.revise", &f.params).await;
            assert_eq!(refused["code"], json!("AUTH_FORBIDDEN"));
            let pending = calls.ok("inputs.revisionPending", &target).await;
            assert!(pending.get("payload").is_none());
            assert_eq!(f.log(), before);
            // A separate owner credential never substitutes for the caller's revoked original.
            f.revoke().await;
            assert_eq!(f.refused("inputs.revise", &f.params).await, json!("AUTH_INVALID"));
            assert_eq!(f.log(), before);
            drop((calls, alternate));
            f.close().await;
        });
    }
}

#[test]
fn replaces_a_pending_revision_through_the_same_registered_authenticated_service() {
    run(async {
        let f = fixture().await;
        let first = f.revise().await;
        let retry = json!({ "idempotencyKey": "replace-revision" });
        let params = json!({ "command": replacement(&first), "retry": retry });
        let mut socket = f.open(Transport::Socket, &f.alice).await;
        let replaced = resolved(socket.ok("inputs.replaceRevision", &params).await);
        assert_ne!(replaced["result"]["revisionId"], first["result"]["revisionId"]);
        assert_eq!(f.ok("inputs.replaceRevision", &params).await, replay_of(&replaced));
        let mut target = pending_target(&first);
        target["revisionId"] = replaced["result"]["revisionId"].clone();
        let pending = socket.ok("inputs.revisionPending", &json!({ "target": target })).await;
        let text = json!({ "kind": "text", "text": "PRIVATE REPLACEMENT" });
        assert_includes(&pending, json!({ "payload": text }));
        assert!(!stringify(&f.events().await).contains("PRIVATE REPLACEMENT"));
        drop(socket);
        f.close().await;
    });
}

#[test]
fn never_fabricates_cached_acceptance_when_the_authoritative_publication_marker_is_missing() {
    run(async {
        let f = fixture().await;
        let before = f.log();
        f.revise().await;
        std::fs::write(f.log_file(), &before).unwrap();
        let mut calls = f.open(Transport::Http, &f.alice).await;
        let refused = calls.refused("inputs.revise", &f.params).await;
        assert_eq!(refused["code"], json!("RUN_STATE"));
        assert_eq!(refused["details"]["reason"], json!("revision-publication-uncertain"));
        assert_eq!(f.log(), before);
        f.close().await;
    });
}

#[test]
fn omits_optional_boundaries_without_inventing_a_destination() {
    let malformed: fn(&mut RevisionBoundary) = |boundary| {
        let RevisionCapabilityPayload::Text(text) = &mut boundary.capability.payload else {
            panic!("a correction with text");
        };
        text.max_bytes = 0;
    };
    let cases: [(&str, usize, fn(&mut RevisionBoundary)); 4] = [
        ("ambiguous", 2, |_| {}),
        ("malformed", 1, malformed),
        ("moved", 1, |boundary| boundary.status = BoundaryStatus::Moved),
        ("wrong-input", 1, |boundary| {
            boundary.target.step_run_id = "other-step".to_owned();
        }),
    ];
    for (kind, count, change) in cases {
        run(async {
            let f = fixture().await;
            let mut boundary = f.boundary.clone();
            change(&mut boundary);
            f.served.boundaries.answer(move || Ok(vec![boundary.clone(); count]));
            let page = f.ok("inputs.list", &owned()).await;
            assert_eq!(length(&page["inputs"]), 1, "{kind}");
            assert!(page["inputs"][0].get("revision").is_none(), "{kind}: {page:?}");
            f.close().await;
        });
    }
}

/// A boundary with fields that its schema does not have cannot be made here, and the read model cannot be
/// made to answer with a revision of its own. So: the private fields that a boundary does have, and a
/// caller that gets no revision.
#[test]
fn allows_only_schema_approved_boundary_fields() {
    run(async {
        let f = fixture().await;
        let mut poisoned = f.boundary.clone();
        poisoned.attempt_id = "PRIVATE ATTEMPT".to_owned();
        poisoned.generation_id = "PRIVATE GENERATION".to_owned();
        poisoned.workflow_revision = "PRIVATE WORKFLOW".to_owned();
        f.served.boundaries.answer(move || Ok(vec![poisoned.clone()]));
        let page = f.ok("inputs.list", &owned()).await;
        assert_eq!(page["inputs"][0]["revision"]["target"], to_value(&f.boundary.target));
        assert!(!stringify(&page).contains("PRIVATE"), "{page:?}");
        let denied = f.ok_as(&f.reader, "inputs.list", &json!({})).await;
        assert!(denied["inputs"][0].get("revision").is_none());
        f.close().await;
    });
}

#[test]
fn observes_an_actively_leased_boundary_but_surfaces_unexpected_store_failures() {
    run(async {
        let f = fixture().await;
        let lease = f.lease("interpreter").await;
        let page = f.ok("inputs.list", &owned()).await;
        assert_eq!(page["inputs"][0]["revision"]["target"], to_value(&f.boundary.target));
        let leases = &f.served.stores.leases;
        let still = leases.get("run:owned").await.unwrap().unwrap();
        assert_eq!(still.guarded_id, lease.guarded_id);
        leases.release(&lease).await.unwrap();
        let failure = OrreryError::new(ErrorCode::StoreWrite, "failed");
        f.served.boundaries.failures.borrow_mut().push_back(failure);
        assert_eq!(f.refused("inputs.list", &owned()).await, json!("STORE_WRITE"));
        f.close().await;
    });
}

#[test]
fn observes_a_busy_run_again_and_reports_one_that_never_settles_as_an_omission() {
    run(async {
        let f = fixture().await;
        // Twice moved under the read, then still: the third observation answers.
        f.served.boundaries.failures.borrow_mut().extend([moved(), moved()]);
        let settled = f.ok("inputs.list", &owned()).await;
        assert_eq!(settled["inputs"][0]["revision"]["target"], to_value(&f.boundary.target));
        assert_eq!(settled["pendingRevisions"]["incomplete"], json!(false));
        // Never still: the row keeps no revision enrichment and discovery names the run as omitted.
        f.served.boundaries.answer(|| Err(moved()));
        let busy = f.ok("inputs.list", &owned()).await;
        assert_eq!(length(&busy["inputs"]), 1);
        assert!(busy["inputs"][0].get("revision").is_none());
        assert_eq!(busy["pendingRevisions"]["incomplete"], json!(true));
        f.close().await;
    });
}

#[test]
fn rechecks_the_original_credential_after_a_protected_boundary_read() {
    run(async {
        let f = fixture().await;
        f.revoke_at(&f.served.boundaries.read);
        assert_eq!(f.refused("inputs.list", &owned()).await, json!("AUTH_INVALID"));
        f.close().await;
    });
}

/// The credential of a call belongs to another principal once the call reads its first log. That its
/// credential then has another id, as in the second TypeScript case, no credential file can say: a
/// credential is looked up by its id.
#[test]
fn rejects_a_changed_current_principal_before_protected_revision_access() {
    for method in ["inputs.revise", "inputs.list"] {
        run(async {
            let f = fixture().await;
            let params = if method == "inputs.revise" {
                f.params.clone()
            } else {
                owned()
            };
            let (file, id) = (credentials_file(&f.directory), f.alice.credential.id.clone());
            let entered = f.served.journal.entered.get();
            f.served.watched.events.once(move || async move {
                rewrite_credential(&file, &id, |record| record["principal"] = json!("owner"));
                Ok(())
            });
            assert_eq!(f.refused(method, &params).await, json!("AUTH_FORBIDDEN"), "{method}");
            assert_eq!(f.served.journal.entered.get(), entered);
            assert_eq!(f.asked(), [] as [&str; 0]);
            f.close().await;
        });
    }
}

#[test]
fn rechecks_the_original_credential_after_acquiring_the_protected_fence() {
    for replay in [false, true] {
        run(async {
            let f = fixture().await;
            if replay {
                f.revise().await;
            }
            let before = f.log();
            f.revoke_at(&f.served.watched.acquired);
            assert_eq!(f.refused("inputs.revise", &f.params).await, json!("AUTH_INVALID"));
            assert_eq!(f.log(), before);
            f.close().await;
        });
    }
}

#[test]
fn rechecks_root_ownership_before_cached_replay_and_protected_boundary_projection() {
    run(async {
        let f = fixture().await;
        f.revise().await;
        f.served.ownership.forget("owned", "alice").unwrap();
        f.served.ownership.flush("owned").await.unwrap();
        let entered = f.served.journal.entered.get();
        assert_eq!(f.refused("inputs.revise", &f.params).await, json!("RUN_NOT_FOUND"));
        let page = f.ok("inputs.list", &json!({})).await;
        assert_includes(&page, json!({ "inputs": [], "waiting": 0 }));
        assert_eq!(f.served.journal.entered.get(), entered);
        assert_eq!(f.asked(), [] as [&str; 0]);
        f.close().await;
    });
}

#[test]
fn rediscovers_current_pending_metadata_after_the_answered_gate_and_a_daemon_restart() {
    for transport in BOTH {
        run(async {
            let mut f = fixture().await;
            let first = f.revise().await;
            f.close().await;
            f.served = serve(&f.directory, Mode::Enabled).await;
            let mut calls = f.open(transport, &f.alice).await;
            let page = calls.ok("inputs.list", &owned()).await;
            assert_eq!(page["inputs"], json!([]));
            assert_eq!(page["waiting"], json!(0));
            let expected = json!({
                "items": [{
                    "target": pending_target(&first),
                    "expectedRevision": first["result"]["expectedRevision"],
                    "state": "pending",
                }],
                "incomplete": false,
            });
            assert_eq!(page["pendingRevisions"], expected);
            let target = json!({ "target": page["pendingRevisions"]["items"][0]["target"] });
            let pending = calls.ok("inputs.revisionPending", &target).await;
            let correction = json!({ "kind": "text", "text": "PRIVATE CORRECTION" });
            assert_includes(&pending, json!({ "payload": correction }));
            let discovered = stringify(&page["pendingRevisions"]);
            for hidden in [
                "PRIVATE",
                "capability",
                "payload",
                "provenance",
                "generationId",
                "replacementAllowed",
                "inputSchema",
            ] {
                assert!(!discovered.contains(hidden), "{hidden}");
            }
            assert_eq!(f.decisions().await, 1);
            let events = f.events().await;
            let answered = |event: &&OrreryEvent| matches!(event.payload, OrreryEventPayload::HumanAnswered(_));
            assert_eq!(events.iter().filter(answered).count(), 0);
            drop(calls);
            f.close().await;
        });
    }
}

#[test]
fn discovers_only_the_current_replacement_separate_from_unanswered_input_counts() {
    run(async {
        let f = fixture().await;
        let first = f.revise().await;
        let params = json!({ "command": replacement(&first), "retry": {} });
        let next = resolved(f.ok("inputs.replaceRevision", &params).await);
        let batch = json!({ "revisionRunIds": ["owned", "unowned", "does-not-exist", "legacy"] });
        let page = f.ok("inputs.list", &batch).await;
        // The child gate remains unanswered; the correction is not another gate.
        assert_eq!(page["waiting"], json!(1));
        assert_includes(&page["inputs"], json!([{ "runId": "child" }]));
        let expected = json!({
            "incomplete": false,
            "items": [{
                "target": { "revisionId": next["result"]["revisionId"] },
                "expectedRevision": next["result"]["expectedRevision"],
                "state": "pending",
            }],
        });
        assert_includes(&page["pendingRevisions"], expected);
        let superseded = first["result"]["revisionId"].as_str().unwrap();
        assert!(!stringify(&page["pendingRevisions"]).contains(superseded));
        f.close().await;
    });
}

/// Hand the pending correction to an agent, and say how that ended.
async fn deliver(f: &Fixture, accepted: &Json, delivery: RevisionHandoffState, state: RevisionState) {
    let revision_id = accepted["result"]["revisionId"].as_str().unwrap();
    let journal = f.served.revisions.journal();
    let delivered = with_run(&*journal, "owned", async |tx| {
        let record = tx.record(revision_id).await?.unwrap();
        let mut claimed = RevisionRecord {
            delivery: RevisionHandoffState::Claimed,
            prompt: Some("PRIVATE PROMPT".to_owned()),
            handoff_id: Some(random_uuid()),
            ..record.clone()
        };
        claimed.receipt.expected_revision = random_uuid();
        tx.transition(claimed.clone(), &record.receipt.expected_revision)
            .await?;
        let mut ended = claimed.clone();
        ended.delivery = delivery;
        ended.receipt.expected_revision = random_uuid();
        ended.receipt.state = state;
        tx.transition(ended, &claimed.receipt.expected_revision).await
    });
    delivered.await.unwrap();
}

#[test]
fn reports_the_authoritative_state_without_reopening_the_gate() {
    for (reason, state) in [
        ("delivered", "delivered"),
        ("cancelled", "rejected"),
        ("delivery-uncertain", "pending"),
    ] {
        run(async {
            let f = fixture().await;
            let first = f.revise().await;
            match reason {
                "cancelled" => append(&f.served.stores, "owned", "run.cancelled", json!({})).await,
                "delivered" => {
                    deliver(&f, &first, RevisionHandoffState::Confirmed, RevisionState::Delivered).await;
                }
                _ => deliver(&f, &first, RevisionHandoffState::Uncertain, RevisionState::Pending).await,
            }
            let page = f.ok("inputs.list", &owned()).await;
            let expected = json!({
                "inputs": [],
                "waiting": 0,
                "pendingRevisions": {
                    "incomplete": false,
                    "items": [{
                        "target": { "revisionId": first["result"]["revisionId"] },
                        "state": state,
                        "unavailableReason": reason,
                    }],
                },
            });
            assert_includes(&page, expected);
            assert!(!stringify(&page).contains("PRIVATE"), "{page:?}");
            f.close().await;
        });
    }
}

#[test]
fn keeps_global_discovery_incomplete_while_exact_leased_observations_remain_readable() {
    run(async {
        let f = fixture().await;
        f.revise().await;
        let page = f.ok("inputs.list", &json!({})).await;
        let everywhere = json!({ "items": [], "incomplete": true, "reason": "run-scope-required" });
        assert_eq!(page["pendingRevisions"], everywhere);
        let lease = f.lease("interpreter").await;
        let page = f.ok("inputs.list", &json!({ "revisionRunIds": ["owned"] })).await;
        let one = json!({ "items": [{ "state": "pending" }], "incomplete": false });
        assert_includes(&page["pendingRevisions"], one);
        f.served.stores.leases.release(&lease).await.unwrap();
        let details = json!({ "reason": "revision-publication-uncertain" });
        let uncertain = OrreryError::new(ErrorCode::RunState, "uncertain protected journal").with_details(details);
        f.served.boundaries.failures.borrow_mut().push_back(uncertain);
        let mut calls = f.open(Transport::Http, &f.alice).await;
        let refused = calls.refused("inputs.list", &owned()).await;
        assert_eq!(refused["code"], json!("RUN_STATE"));
        assert_eq!(refused["details"]["reason"], json!("revision-publication-uncertain"));
        f.close().await;
    });
}

#[test]
fn authorizes_run_batches_before_reading_metadata_and_supplies_no_data_bearing_denied_omissions() {
    run(async {
        let f = fixture().await;
        let first = f.revise().await;
        let page = f.ok_as(&f.reader, "inputs.list", &owned()).await;
        let target = json!({ "revisionId": first["result"]["revisionId"] });
        let expected = json!({ "incomplete": false, "items": [{ "target": target }] });
        assert_includes(&page["pendingRevisions"], expected);
        assert!(!stringify(&page["pendingRevisions"]).contains("PRIVATE"));
        let target = json!({ "target": page["pendingRevisions"]["items"][0]["target"] });
        let pending = f.ok_as(&f.reader, "inputs.revisionPending", &target).await;
        assert!(pending.get("payload").is_none());
        f.served.boundaries.asked.borrow_mut().clear();
        let batch = json!({ "runId": "owned", "revisionRunIds": ["owned", "legacy", "absent"] });
        let denied = f.ok_as(&f.bob, "inputs.list", &batch).await;
        let nothing = json!({ "items": [], "incomplete": false });
        assert_includes(
            &denied,
            json!({ "inputs": [], "waiting": 0, "pendingRevisions": nothing }),
        );
        assert_eq!(f.asked(), [] as [&str; 0]);
        f.revoke().await;
        assert_eq!(f.refused("inputs.list", &owned()).await, json!("AUTH_INVALID"));
        f.close().await;
    });
}

#[test]
fn requires_strict_bounded_run_batches_and_unambiguous_incomplete_summaries() {
    run(async {
        let f = fixture().await;
        let many: Vec<String> = (0..21).map(|index| format!("run-{index}")).collect();
        for run_ids in [json!([]), json!(["owned", "owned"]), json!(many), json!([""])] {
            let params = json!({ "revisionRunIds": run_ids });
            assert!(INPUTS_LIST_PARAMS_SCHEMA.safe_parse(&params).is_err(), "{params:?}");
            assert_eq!(f.refused("inputs.list", &params).await, json!("PROTOCOL_MESSAGE"));
            let refused = f.refused_as(&f.no_read, "inputs.list", &params).await;
            assert_eq!(refused, json!("AUTH_FORBIDDEN"));
        }
        for invalid in [
            json!({ "items": [], "incomplete": true }),
            json!({ "items": [], "incomplete": false, "reason": "limit" }),
            json!({ "items": [], "incomplete": true, "reason": "secret-run", "runId": "private" }),
        ] {
            assert!(
                PENDING_REVISIONS_DISCOVERY_SCHEMA.safe_parse(&invalid).is_err(),
                "{invalid:?}"
            );
        }
        f.close().await;
    });
}

#[test]
fn marks_ambiguous_and_malformed_current_revision_discovery_incomplete() {
    for (kind, count) in [("ambiguous", 2), ("malformed", 1)] {
        run(async {
            let f = fixture().await;
            f.revise().await;
            let mut boundary = f.served.revisions.read_boundaries("owned").await.unwrap().remove(0);
            if kind == "malformed" {
                boundary.attempt_id.clear();
            }
            f.served.boundaries.answer(move || Ok(vec![boundary.clone(); count]));
            let page = f.ok("inputs.list", &owned()).await;
            let discovery = json!({ "items": [], "incomplete": true, "reason": "boundary-unavailable" });
            let expected = json!({ "inputs": [], "waiting": 0, "pendingRevisions": discovery });
            assert_includes(&page, expected);
            f.close().await;
        });
    }
}

#[test]
fn caps_protected_metadata_reads_before_collecting_an_oversized_batch_and_reports_the_limit() {
    run(async {
        let f = fixture().await;
        f.revise().await;
        let boundary = f.served.revisions.read_boundaries("owned").await.unwrap().remove(0);
        let batch: Vec<RevisionBoundary> = (0..60)
            .map(|index| {
                let mut boundary = boundary.clone();
                if index > 0 {
                    boundary.target.destination_id = format!("unavailable-{index}");
                }
                boundary
            })
            .collect();
        f.served.boundaries.answer(move || Ok(batch.clone()));
        let observed = f.served.read_journal.entered.get();
        let page = f.ok("inputs.list", &owned()).await;
        // Each target that is looked at takes one observation of its own.
        assert_eq!(f.served.read_journal.entered.get() - observed, 50);
        let limited = json!({ "incomplete": true, "reason": "limit" });
        assert_includes(&page["pendingRevisions"], limited);
        assert_eq!(length(&page["pendingRevisions"]["items"]), 1);
        let summary = &page["pendingRevisions"]["items"][0];
        let discovery = |items: Vec<Json>| json!({ "incomplete": false, "items": items });
        let schema = &PENDING_REVISIONS_DISCOVERY_SCHEMA;
        assert!(schema.safe_parse(&discovery(vec![summary.clone()])).is_ok());
        assert!(schema.safe_parse(&discovery(vec![summary.clone(); 51])).is_err());
        let mut telling = summary.clone();
        telling["payload"] = json!("PRIVATE");
        assert!(schema.safe_parse(&discovery(vec![telling])).is_err());
        f.close().await;
    });
}

#[test]
fn rechecks_the_current_credential_after_pending_boundary_discovery() {
    run(async {
        let f = fixture().await;
        f.revise().await;
        f.revoke_at(&f.served.boundaries.read);
        assert_eq!(f.refused("inputs.list", &owned()).await, json!("AUTH_INVALID"));
        f.close().await;
    });
}

/// A visibility change after enrichment starts refuses the whole response, including already projected
/// input restrictions, pending metadata and omission counts.
#[test]
fn rechecks_current_ownership_after_pending_boundary_discovery() {
    run(async {
        let f = fixture().await;
        f.revise().await;
        let ownership = f.served.ownership.clone();
        f.served.boundaries.read.once(move || async move {
            ownership.forget("owned", "alice")?;
            ownership.flush("owned").await
        });
        assert_eq!(f.refused("inputs.list", &owned()).await, json!("AUTH_FORBIDDEN"));
        f.close().await;
    });
}

#[test]
fn keeps_retry_keys_unclaimed_while_an_external_execution_owner_holds_the_run() {
    for transport in BOTH {
        run(async {
            let f = fixture().await;
            let mut calls = f.open(transport, &f.alice).await;
            let lease = f.lease("external-execution-owner").await;
            let refused = calls.refused("inputs.revise", &f.params).await;
            assert_eq!(refused["code"], json!("RUN_LEASED"));
            assert_eq!(f.served.claims.claimed.get(), 0);
            let boundaries = f.served.revisions.read_boundaries("owned").await.unwrap();
            assert_eq!(boundaries.len(), 1);
            let leases = &f.served.stores.leases;
            leases.release(&lease).await.unwrap();
            assert!(leases.get("run:owned").await.unwrap().is_none());
            let accepted = resolved(calls.ok("inputs.revise", &f.params).await);
            let replay = resolved(calls.ok("inputs.revise", &f.params).await);
            assert_eq!(replay, replay_of(&accepted));
            assert_eq!(f.decisions().await, 1);
            drop(calls);
            f.close().await;
        });
    }
}

#[test]
fn refuses_fresh_input_that_is_stale_or_too_long_before_consuming_its_retry_key() {
    for (field, value, code) in [
        (
            "/command/target/expectedRevision",
            "not-current".to_owned(),
            "REVISION_STALE",
        ),
        ("/command/payload/text", "x".repeat(1025), "WORKFLOW_INPUT_INVALID"),
    ] {
        run(async {
            let f = fixture().await;
            let mut refused = f.params.clone();
            *refused.pointer_mut(field).unwrap() = json!(value);
            assert_eq!(f.refused("inputs.revise", &refused).await, json!(code));
            assert_eq!(f.served.claims.batch().await.unwrap(), [] as [&str; 0]);
            let accepted = f.revise().await;
            assert_eq!(f.revise().await["result"], accepted["result"]);
            assert_eq!(f.refused("inputs.revise", &refused).await, json!("RETRY_CONFLICT"));
            f.close().await;
        });
    }
}

/// A read that observes the run holds no lease of it: a correction goes through meanwhile, and the read,
/// whose observation is then out of date, is refused.
#[test]
fn does_not_let_a_held_authenticated_observational_read_take_the_writer_lease() {
    for transport in BOTH {
        run(async {
            let f = fixture().await;
            let held = Held::default();
            let own = held.clone();
            f.served.watched.observed.once(move || async move {
                own.entered.release();
                own.finish.passed().await;
                Ok(())
            });
            let (refused, accepted) = match transport {
                Transport::Http => {
                    let mut reading = f.open(transport, &f.alice).await;
                    let run = owned();
                    let correct = async {
                        held.entered.passed().await;
                        assert!(f.served.stores.leases.get("run:owned").await.unwrap().is_none());
                        let accepted = f.revise().await;
                        held.finish.release();
                        accepted
                    };
                    tokio::join!(reading.refused("inputs.list", &run), correct)
                }
                // Both over one connection, which answers the correction first.
                Transport::Socket => {
                    let mut client = Client::open_as(&f.served.daemon, &f.alice.token).await;
                    let ask = async |client: &mut Client, id: i64, method: &str, params: &Json| {
                        let call = stringify(&request(id, method, params.clone()));
                        client.send(Message::text(call)).await;
                    };
                    ask(&mut client, 1, "inputs.list", &owned()).await;
                    held.entered.passed().await;
                    assert!(f.served.stores.leases.get("run:owned").await.unwrap().is_none());
                    ask(&mut client, 2, "inputs.revise", &f.params).await;
                    let revised = client.response().await;
                    assert_eq!(revised["id"], json!(2));
                    held.finish.release();
                    let read = client.response().await;
                    assert_eq!(read["id"], json!(1));
                    (refusal(read), resolved(result(revised)))
                }
            };
            assert_eq!(refused["code"], json!("RUN_STATE"), "{refused:?}");
            let mut calls = f.open(transport, &f.alice).await;
            let again = resolved(calls.ok("inputs.revise", &f.params).await);
            assert_eq!(again["operationId"], accepted["operationId"]);
            let target = json!({ "target": pending_target(&accepted) });
            let pending = calls.ok("inputs.revisionPending", &target).await;
            assert_eq!(pending["payload"], f.params["command"]["payload"]);
            assert_eq!(f.decisions().await, 1);
            drop(calls);
            f.close().await;
        });
    }
}

#[test]
fn rechecks_current_authority_after_the_final_observational_snapshot() {
    for transport in BOTH {
        run(async {
            let f = fixture().await;
            let mut calls = f.open(transport, &f.alice).await;
            let accepted = resolved(calls.ok("inputs.revise", &f.params).await);
            f.revoke_at(&f.served.watched.verified);
            let target = json!({ "target": pending_target(&accepted) });
            let refused = calls.refused("inputs.revisionPending", &target).await;
            assert_eq!(refused["code"], json!("AUTH_INVALID"));
            assert!(!stringify(&refused).contains("PRIVATE CORRECTION"));
            drop(calls);
            f.close().await;
        });
    }
}

#[test]
fn the_operator_revision_alias_uses_the_real_protected_service() {
    for transport in BOTH {
        run(async {
            let f = fixture().await;
            let mut calls = f.open(transport, &f.alice).await;
            let discovery = calls.ok("operator.discover", &json!({})).await;
            assert!(has(&discovery["operations"], "operator.revise"));
            let mut params = f.params.clone();
            params["target"] = discovery["target"].clone();
            let accepted = resolved(calls.ok("operator.revise", &params).await);
            assert_eq!(accepted["replayed"], json!(false));
            assert_eq!(calls.ok("operator.revise", &params).await, replay_of(&accepted));
            assert_eq!(f.decisions().await, 1);
            let refused = f.refused_as(&f.bob, "operator.revise", &params).await;
            assert_eq!(refused, json!("RUN_NOT_FOUND"));
            f.revoke().await;
            assert_eq!(f.refused("operator.revise", &params).await, json!("AUTH_INVALID"));
            drop(calls);
            f.close().await;
        });
    }
}
