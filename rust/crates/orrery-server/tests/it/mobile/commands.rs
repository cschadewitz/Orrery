//! What a phone may do (#476): packages/daemon/test/mobile-commands.test.ts.
//!
//! The mobile command surface through the real authenticated daemon, the file retry journal, the file
//! device registry, the real engine and the file run store: a phone cancels a run, confirmed with its
//! enrolled confirmation key over the daemon's nonce and authorized by the device's own credential
//! alone, and answers a phone gate (#476, 2.172): a gate its workflow marked `phone: continue-or-stop`,
//! with Orrery's words and none of the author's. Every unmarked gate stays on the desktop, whatever its
//! option ids and labels. Launch is refused.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_admission::admission_retry::RegisteredRetryClaims;
use orrery_admission::configuration_generation::{ConfigurationGenerations, GenerationAssets, GenerationOptions};
use orrery_admission::direct_admission::DirectAdmissionService;
use orrery_admission::program::{RequestSubmissionOptions, RequestSubmissionService};
use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::credentials::{CredentialStore, IssueOptions, Issued};
use orrery_auth::daemon_identity::create_daemon_identity;
use orrery_auth::devices::{
    ArtifactBodies, DeviceCommandRecord, DeviceFile, DeviceMode, DevicePolicyRecord, DeviceRecord, DeviceRegistry,
};
use orrery_auth::method::{OperatorDecisionKind, OperatorDecisionTarget};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{
    DeviceAudience, DeviceBinding, MobilePermission, Permission, PresetName, Principal, ResourceScope, RunScope,
};
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, EngineSource};
use orrery_base::{
    Clock, Json, LocalBoxFuture, OrreryError, Result, SystemClock, Work, iso_from_ms, json, system_clock,
};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_control::admission_retry::{AdmissionRetryModel, AdmissionRetryOptions};
use orrery_control::control::{AnswerCall, ControlModel, ControlModelOptions};
use orrery_control::execution_runtime::{DaemonExecutionRuntime, ExecutionRuntimeOptions};
use orrery_control::operator_commands::{
    OperatorAnswerCommand, OperatorCancelCommand, OperatorCommandEffects, OperatorCommandKind, OperatorCommandModel,
    OperatorCommandRuns,
};
use orrery_core::config::parse_orrery_config;
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::parse_workflow;
use orrery_dashboard::mobile_commands::{MobileCommandFields, MobileCommandKind, command_digest, idempotency_key};
use orrery_engine::orchestrator::{Orchestrator as Engine, OrchestratorOptions};
use orrery_js::json::{from_value, to_value};
use orrery_model::admission_retry::{
    AdmissionRetryFaults, RetryAuthority, RetryAuthorityFn, RetryLookup, RetryOptions, RetryResult,
};
use orrery_model::{MutationActor, OrreryEvent, RunState, RunStatus, WorkflowDefinition};
use orrery_plan::MemoryAdmissionStore;
use orrery_protocol::InputsAnswerParams;
use orrery_protocol::generated::operator_mutations::OPERATOR_MUTATION_CONTRACTS;
use orrery_protocol::mobile::*;
use orrery_reads::read_model::ReadModel;
use orrery_run::human_input::PausingHumanInput;
use orrery_run::live_input::LiveExecution as _;
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_run::orchestrator::{
    AnswerGuard, CancelGuard, Orchestrator, SessionFactory, SessionOrigin, run_lease_resource,
};
use orrery_schema::Parse as _;
use orrery_server::{DaemonHandle, DaemonOptions, DevicesSource, MethodSources, OperatorSources, start_daemon};
use orrery_store::{
    FileRetryClaimStore, Lease, LeaseRequest, LeaseStore, RetryClaimStoreOptions, Stores, WorkflowVersionStore,
    file_stores,
};
use orrery_sys::crypto::random_uuid;
use orrery_testkit::assert_includes;
use pretty_assertions::{assert_eq, assert_ne};
use tempfile::TempDir;
use tokio::time::{Instant, sleep};

use super::{all, scope};
use crate::phone::{Phone, text};
use crate::support::{request, rpc_as, run};

const PROGRAM: &str = r#"
id: program
name: Program
version: "1"
start: s
nodes:
  s: { type: start }
  e: { type: end }
edges: [{ from: s, to: e }]
"#;

const REVIEW: &str = r#"id: review
name: Review
version: "1"
start: start
nodes:
  start: {type: start}
  gate: {type: gate, question: Continue?, options: [approve, reject]}
  end: {type: end}
edges: [{from: start, to: gate}, {from: gate, to: end, when: "choice == 'approve'"}, {from: gate, to: end, when: "choice == 'reject'"}]
"#;

/// Author-defined gates: workflow id, question, and each option's id and label. Their option ids are
/// the familiar ones, and their labels, the words the desktop shows, say something else, or only the
/// same thing. A phone cannot tell them apart: all stay on the desktop.
const GATES: [(&str, &str, [(&str, &str); 2]); 3] = [
    (
        "rollback",
        "Error rate doubled after the deploy",
        [("yes", "Keep the current release"), ("no", "Roll back")],
    ),
    (
        "migration",
        "Run the schema change on production",
        [
            ("approve", "Drop the legacy tables now"),
            ("reject", "Keep writing to both schemas"),
        ],
    ),
    ("canonical", "Continue?", [("approve", "Approve"), ("reject", "Reject")]),
];

/// The workflow of one of [`GATES`].
fn gated((id, question, options): (&str, &str, [(&str, &str); 2])) -> String {
    let listed = options.map(|(option, label)| format!(r#"{{id: "{option}", label: "{label}"}}"#));
    let edges = options.map(|(option, _)| format!(r#"{{from: gate, to: end, when: "choice == '{option}'"}}"#));
    let (listed, edges) = (listed.join(", "), edges.join(", "));
    format!(
        r#"id: {id}
name: {id}
version: "1"
start: start
nodes:
  start: {{type: start}}
  gate: {{type: gate, question: "{question}", options: [{listed}]}}
  end: {{type: end}}
edges: [{{from: start, to: gate}}, {edges}]
"#
    )
}

/// Author text planted in phone gates (#476, 2.172): the question, each label, a consequence, a node's
/// name and a later step's prompt. None of it may reach any mobile reply.
const PLANTED: [&str; 6] = [
    "PLANTED-QUESTION-4c1e",
    "PLANTED-LABEL-CONTINUE-4c1e",
    "PLANTED-LABEL-STOP-4c1e",
    "PLANTED-CONSEQUENCE-4c1e",
    "PLANTED-NAME-4c1e",
    "PLANTED-PROMPT-4c1e",
];

/// A phone gate, `deploy`: `ship` continues past it, `halt` routes to an end that stops the run.
const RELEASE: &str = r#"id: release
name: Release
version: "1"
start: start
nodes:
  start: {type: start}
  deploy:
    type: gate
    name: "PLANTED-NAME-4c1e"
    phone: continue-or-stop
    question: "PLANTED-QUESTION-4c1e"
    options:
      - {id: ship, label: "PLANTED-LABEL-CONTINUE-4c1e", consequence: "PLANTED-CONSEQUENCE-4c1e"}
      - {id: halt, label: "PLANTED-LABEL-STOP-4c1e"}
  publish: {type: set, vars: {published: true}}
  stopped: {type: end, outcome: cancelled}
  done: {type: end}
edges:
  - {from: start, to: deploy}
  - {from: deploy, to: stopped, when: "choice == 'halt'"}
  - {from: deploy, to: publish, when: "choice == 'ship'"}
  - {from: publish, to: done}
"#;

/// The same marked gate, continuing into a step whose prompt is author text (a plugin's node).
const PROMPTED: &str = r#"id: prompted
name: Prompted
version: "1"
start: start
nodes:
  start: {type: start}
  approve-build:
    type: gate
    phone: continue-or-stop
    question: "PLANTED-QUESTION-4c1e"
    options: [{id: go, label: "PLANTED-LABEL-CONTINUE-4c1e"}, {id: stop, label: "PLANTED-LABEL-STOP-4c1e"}]
  build: {type: "custom:notes", description: "PLANTED-NAME-4c1e", prompt: "PLANTED-PROMPT-4c1e"}
  stopped: {type: end, outcome: failure}
  done: {type: end}
edges:
  - {from: start, to: approve-build}
  - {from: approve-build, to: build, when: "choice == 'go'"}
  - {from: approve-build, to: stopped}
  - {from: build, to: done}
"#;

/// Opens no session.
struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("this test opens no agent"))
    }
}

type Meanwhile = Box<dyn FnOnce() -> LocalBoxFuture<'static, ()>>;

/// The file lease store, with something that happens once while a run's lease is taken to cancel it.
struct Leases {
    file: Rc<dyn LeaseStore>,
    /// The run's lease, and what happens.
    on_cancel: RefCell<Option<(String, Meanwhile)>>,
}

#[async_trait(?Send)]
impl LeaseStore for Leases {
    fn clock(&self) -> Option<Rc<dyn Clock>> {
        self.file.clock()
    }
    async fn with_ownership(&self, lease: &Lease, write: Work<'_>) -> Result<()> {
        self.file.with_ownership(lease, write).await
    }
    async fn acquire(&self, request: LeaseRequest) -> Result<Lease> {
        let cancels = request.note.as_deref() == Some("cancel");
        let due = |held: &mut (String, Meanwhile)| cancels && held.0 == request.resource;
        let meanwhile = self.on_cancel.borrow_mut().take_if(due);
        if let Some((_, meanwhile)) = meanwhile {
            meanwhile().await;
        }
        self.file.acquire(request).await
    }
    async fn renew(&self, lease: &Lease) -> Result<Option<Lease>> {
        self.file.renew(lease).await
    }
    async fn release(&self, lease: &Lease) -> Result<()> {
        self.file.release(lease).await
    }
    async fn get(&self, resource: &str) -> Result<Option<Lease>> {
        self.file.get(resource).await
    }
    async fn list(&self) -> Result<Vec<Lease>> {
        self.file.list().await
    }
    async fn force_release(&self, resource: &str) -> Result<Option<Lease>> {
        self.file.force_release(resource).await
    }
}

struct Runs(Rc<Engine>);

#[async_trait(?Send)]
impl OperatorCommandRuns for Runs {
    async fn get_state(&self, run_id: &str) -> Result<RunState> {
        self.0.get_state(run_id).await
    }
    async fn events(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.0.stores().events.read(run_id).await
    }
}

/// The configuration that runs are admitted under: the workflows that the engine knows.
async fn configured(engine: &Rc<Engine>) -> Rc<ConfigurationGenerations> {
    let admission: Weak<Engine> = Rc::downgrade(engine);
    let admission: Weak<dyn Orchestrator> = admission;
    let workflows = engine.workflows.clone();
    let options = GenerationOptions {
        store: Rc::new(engine.stores().execution.clone()),
        workflows: engine.stores().workflows.clone(),
        load_assets: Rc::new(move |_| {
            let workflows = workflows.list().map(|known| (**known).clone()).collect();
            Box::pin(async move {
                Ok(GenerationAssets {
                    workflows,
                    ..GenerationAssets::default()
                })
            })
        }),
        admission: Rc::new(admission),
        validate_custom_node: None,
        node_types: None,
        restore_plugin_executors: None,
    };
    let config = json!({ "agents": [], "program": { "workflow": "program", "itemWorkflow": "program" } });
    let config = parse_orrery_config(&config).unwrap();
    let generations = ConfigurationGenerations::boot(options, &config, "fixture", None);
    let generations = Rc::new(generations.await.unwrap());
    engine.generations.set(Some(generations.clone()));
    generations
}

/// Admission under a key, over the claims in files, with each admitted run driven by the engine.
fn admissions(
    engine: &Rc<Engine>,
    generations: &Rc<ConfigurationGenerations>,
    claims: &Rc<RegisteredRetryClaims>,
    runtime: &Rc<DaemonExecutionRuntime>,
) -> AdmissionRetryModel {
    let stores = engine.stores();
    let requests = RequestSubmissionService::new(RequestSubmissionOptions {
        stores: stores.clone(),
        clock: system_clock(),
        admissions: Rc::new(MemoryAdmissionStore::default()),
        launches: generations.clone(),
        retries: Some(claims.clone()),
    });
    let direct = DirectAdmissionService::new(stores.clone(), claims.clone(), generations.clone());
    let (driven, runtime) = (engine.clone(), runtime.clone());
    AdmissionRetryModel::new(AdmissionRetryOptions {
        runtime_activity: None,
        claims: claims.clone(),
        requests: Rc::new(requests.unwrap()),
        direct: Rc::new(direct.unwrap()),
        checkpoints: None,
        orchestrator: engine.clone(),
        execute: Rc::new(move |run_id, authority| {
            let (engine, runtime) = (driven.clone(), runtime.clone());
            Box::pin(async move {
                let run = Box::new(|| Box::pin(engine.run(&run_id)) as _);
                runtime.with_resume_authority(&run_id, authority, run).await.map(drop)
            })
        }),
        check_resume_authority: None,
        execution_failed: Rc::new(|_, _| {}),
    })
}

fn policy(mode: DeviceMode) -> DevicePolicyRecord {
    DevicePolicyRecord {
        mode,
        artifact_bodies: None,
        launch: None,
    }
}

/// An enrolled phone.
struct Handset {
    token: String,
    enrollment_id: String,
    credential_id: String,
    confirm: Phone,
}

/// How [`Fixture::enroll`] is to leave a phone.
struct Enrolling {
    policy: DevicePolicyRecord,
    principal: &'static str,
    confirm_key: bool,
    /// Whether its credential holds the command grant. Default: exactly when the policy is `commands`,
    /// as `devices.setPolicy` leaves it.
    grant: Option<bool>,
    scope: ResourceScope,
}

impl Enrolling {
    /// The owner's phone, over every run, with a confirmation key.
    fn of(mode: DeviceMode) -> Self {
        Enrolling {
            policy: policy(mode),
            principal: "owner",
            confirm_key: true,
            grant: None,
            scope: all(),
        }
    }

    fn with_bodies(mode: DeviceMode) -> Self {
        let policy = DevicePolicyRecord {
            artifact_bodies: Some(ArtifactBodies::Allowlisted),
            ..policy(mode)
        };
        Enrolling {
            policy,
            ..Enrolling::of(mode)
        }
    }
}

/// A run parked on its gate, admitted the way an operator admits one.
struct Parked {
    run_id: String,
    step_run_id: String,
    request_id: String,
    /// #474's revision of what the desktop shows of the gate.
    presentation_revision: String,
}

impl Parked {
    fn on_run(&self) -> Json {
        json!({ "runId": self.run_id })
    }

    fn answer_target(&self) -> Json {
        json!({ "runId": self.run_id, "stepRunId": self.step_run_id, "requestId": self.request_id })
    }

    /// The desktop's answer to it.
    fn decision(&self, option_id: &str) -> Json {
        json!({
            "lifetime": "durable",
            "runId": self.run_id,
            "requestId": self.request_id,
            "stepRunId": self.step_run_id,
            "optionId": option_id,
            "resume": false,
        })
    }
}

/// The definitions that runs pinned, of which one can be changed where it is kept.
struct Definitions {
    kept: Rc<dyn WorkflowVersionStore>,
    edited: RefCell<Option<WorkflowDefinition>>,
}

#[async_trait(?Send)]
impl WorkflowVersionStore for Definitions {
    async fn get(&self, id: &str, version: &str) -> Result<Option<WorkflowDefinition>> {
        let edited = self.edited.borrow().clone();
        match edited.filter(|edited| edited.id == id && edited.version == version) {
            Some(edited) => Ok(Some(edited)),
            None => self.kept.get(id, version).await,
        }
    }

    async fn put(&self, def: &WorkflowDefinition) -> Result<bool> {
        self.kept.put(def).await
    }

    async fn versions(&self, id: &str) -> Result<Vec<String>> {
        self.kept.versions(id).await
    }
}

struct Fixture {
    daemon: DaemonHandle,
    engine: Rc<Engine>,
    definitions: Rc<Definitions>,
    leases: Rc<Leases>,
    control: Rc<ControlModel>,
    commands: Rc<OperatorCommandModel>,
    runtime: Rc<DaemonExecutionRuntime>,
    credentials: Rc<CredentialStore>,
    registry: Rc<DeviceRegistry>,
    audit: Rc<MemoryAuditSink>,
    workspace_id: String,
    owner: String,
    /// The desktop's device administration, which the owner preset gives only with the flag on.
    admin: String,
    target: Json,
    /// What a run of `review` is admitted with.
    review: Json,
    keys: Cell<u8>,
    _dir: TempDir,
}

impl Fixture {
    async fn start() -> Self {
        Self::with(true).await
    }

    async fn with(mobile: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store_dir = dir.path().to_str().unwrap().to_owned();
        let stores = file_stores(&store_dir, None, None).unwrap();
        let leases = Rc::new(Leases {
            file: stores.leases.clone(),
            on_cancel: RefCell::default(),
        });
        let definitions = Rc::new(Definitions {
            kept: stores.workflows.clone(),
            edited: RefCell::default(),
        });
        let stores = Stores {
            leases: leases.clone(),
            workflows: definitions.clone(),
            ..stores
        };
        let review = parse_workflow(REVIEW, "review.yaml").unwrap();
        let mut workflows = WorkflowRegistry::default();
        workflows.register(parse_workflow(PROGRAM, "program.yaml").unwrap());
        workflows.register(review);
        for gate in GATES {
            workflows.register(parse_workflow(&gated(gate), "gated.yaml").unwrap());
        }
        workflows.register(parse_workflow(RELEASE, "release.yaml").unwrap());
        workflows.register(parse_workflow(PROMPTED, "prompted.yaml").unwrap());
        let engine = Engine::new(OrchestratorOptions {
            human_input: Some(Rc::new(PausingHumanInput)),
            ..OrchestratorOptions::new(
                stores,
                Rc::new(AgentRegistry::new(system_clock())),
                Rc::new(workflows),
                Rc::new(TemplateRegistry::default()),
                Rc::new(NoAgents),
            )
        });
        let generations = configured(&engine).await;
        let journal = FileRetryClaimStore::new(RetryClaimStoreOptions {
            store_dir,
            execution: engine.stores().execution.clone(),
            faults: Rc::new(AdmissionRetryFaults),
            limits: None,
            lock_timeout_ms: None,
        });
        let journal = Rc::new(journal.unwrap());
        let claims = Rc::new(RegisteredRetryClaims::new(journal, Rc::new(AdmissionRetryFaults)));

        let credentials = Rc::new(CredentialStore::open(dir.path().join("credentials.json")).unwrap());
        let registry = Rc::new(DeviceRegistry::open(dir.path().join("devices.json")).unwrap());
        let ownership = OwnershipStore::open(dir.path().join("ownership.json")).unwrap();
        let audit = Rc::new(MemoryAuditSink::default());
        let owner = IssueOptions {
            principal: "owner".to_owned(),
            preset: Some(PresetName::Owner),
            ..IssueOptions::default()
        };
        let owner = credentials.issue(owner).await.unwrap().token;
        let admin = desktop(&credentials, "owner", &[Permission::DevicesManage]).await.token;

        let identity = create_daemon_identity(&random_uuid());
        let workspace_id = identity.workspace_id.clone();
        let runtime = DaemonExecutionRuntime::new(ExecutionRuntimeOptions {
            instance_id: identity.instance_id.clone(),
            workspace_id: Some(workspace_id.clone()),
            orchestrator: engine.clone(),
            credentials: credentials.clone(),
            ownership: ownership.clone(),
            revalidate_ms: None,
        });
        let runtime = Rc::new(runtime.unwrap());
        engine.live_input.set(Some(runtime.clone()));
        engine.admission_execution.set(Some(runtime.clone()));

        let reads = Rc::new(ReadModel::new(engine.clone(), None));
        let source = EngineSource::new(engine.clone());
        let mut sources = MethodSources::new("test", vec![]);
        sources.identity = Some(identity);
        sources.submission_workspace_id = Some(workspace_id.clone());
        let control = Rc::new(ControlModel::new(ControlModelOptions {
            orchestrator: engine.clone(),
            reads: reads.clone(),
            generations: None,
            permissions_file: None,
            config: None,
            clock: None,
        }));
        sources.control = Some(control.clone());
        sources.reads = Some(reads);
        sources.source = Some(source.clone());
        sources.admission_retries = Some(Rc::new(admissions(&engine, &generations, &claims, &runtime)));
        let commands = OperatorCommandModel::new(claims, Rc::new(Runs(engine.clone())));
        let commands = Rc::new(commands.unwrap());
        sources.operator_commands = Some(commands.clone());
        let auth = DaemonAuthOptions::Token(TokenAuthOptions {
            audit: Some(audit.clone()),
            ..TokenAuthOptions::new(credentials.clone(), ownership, source)
        });
        let mut options = DaemonOptions::new(sources, auth);
        options.workspace_id = Some(workspace_id.clone());
        options.operator = Some(OperatorSources {
            leases: Some(engine.stores().leases.clone()),
            generations: Some(generations),
            live: Some(runtime.port().clone() as _),
            ..OperatorSources::new(engine.stores().events.clone())
        });
        options.devices = mobile.then(|| DevicesSource {
            registry: registry.clone(),
            push_file: Some(dir.path().join("device-push.json")),
            outbox_file: None,
            push: None,
        });
        let mut fixture = Fixture {
            daemon: start_daemon(options).await.unwrap(),
            engine,
            definitions,
            leases,
            control,
            commands,
            runtime,
            credentials,
            registry,
            audit,
            workspace_id,
            owner,
            admin,
            target: Json::Null,
            review: Json::Null,
            keys: Cell::new(0),
            _dir: dir,
        };
        let discovered = fixture.ask("operator.discover", json!({})).await;
        fixture.target = value(&discovered)["target"].clone();
        fixture.review = fixture.command_for("review").await;
        fixture
    }

    /// What a run of this workflow is admitted with.
    async fn command_for(&self, workflow_id: &str) -> Json {
        let params = json!({ "target": self.target, "purpose": "workflow", "workflowId": workflow_id, "vars": {} });
        let preflight = self.ask("operator.preflight", params).await;
        let preflight = value(&preflight);
        json!({
            "workflowId": preflight["workflowId"],
            "workflowVersion": preflight["workflowVersion"],
            "expectedWorkflowRevision": preflight["expectedWorkflowRevision"],
            "expectedConfigGeneration": preflight["expectedConfigGeneration"],
            "vars": {},
        })
    }

    async fn call(&self, token: &str, method: &str, params: Json) -> Json {
        rpc_as(&self.daemon, token, &request(random_uuid(), method, params)).await
    }

    /// [`call`](Self::call), as the owner's desktop.
    async fn ask(&self, method: &str, params: Json) -> Json {
        self.call(&self.owner, method, params).await
    }

    async fn status(&self, run_id: &str) -> RunStatus {
        self.engine.get_state(run_id).await.unwrap().run.status
    }

    /// A run of `review`.
    async fn parked(&self) -> Parked {
        self.parked_with(&self.review).await
    }

    /// A run of the workflow of this id.
    async fn parked_in(&self, workflow_id: &str) -> Parked {
        self.parked_with(&self.command_for(workflow_id).await).await
    }

    async fn parked_with(&self, command: &Json) -> Parked {
        let params = json!({
            "target": self.target,
            "command": command,
            "retry": { "idempotencyKey": format!("run-{}", random_uuid()) },
        });
        let admitted = self.ask("operator.admitRun", params).await;
        let contract = OPERATOR_MUTATION_CONTRACTS.get("operator.admitRun/result").unwrap();
        let admitted = contract.safe_parse(value(&admitted)).unwrap();
        assert_includes(
            &admitted,
            json!({ "state": "resolved", "result": { "state": "accepted" } }),
        );
        let run_id = text(&admitted["result"]["runId"]).to_owned();
        let inputs = async || {
            let listed = self.ask("inputs.list", json!({ "runId": run_id })).await;
            value(&listed)["inputs"].as_array().unwrap().clone()
        };
        until(async || inputs().await.len() == 1).await;
        // Parked, not still being driven: its interpreter has let go.
        until(async || self.status(&run_id).await == RunStatus::Paused).await;
        let lease = run_lease_resource(&run_id);
        until(async || self.leases.get(&lease).await.unwrap().is_none()).await;
        let input = &inputs().await[0];
        Parked {
            step_run_id: text(&input["stepRunId"]).to_owned(),
            request_id: text(&input["id"]).to_owned(),
            presentation_revision: text(&input["presentationRevision"]).to_owned(),
            run_id,
        }
    }

    /// The events of a run that are of this kind.
    async fn events(&self, run: &Parked, kind: &str) -> Vec<Json> {
        let events = self.engine.stores().events.read(&run.run_id).await.unwrap();
        let events = events.iter().map(to_value);
        events.filter(|event| event["type"] == json!(kind)).collect()
    }

    async fn answers(&self, run: &Parked) -> usize {
        self.events(run, "human.answered").await.len()
    }

    /// How many times a run was cancelled, by its log.
    async fn cancels(&self, run: &Parked) -> usize {
        self.events(run, "run.cancelled").await.len()
    }

    /// The desktop answers the gate with this option.
    async fn answer(&self, run: &Parked, option_id: &str) {
        let answer = json!({ "target": self.target, "decision": run.decision(option_id) });
        value(&self.ask("operator.answer", answer).await);
    }

    /// Another key, which nobody has enrolled.
    fn new_key(&self) -> Phone {
        self.keys.set(self.keys.get() + 1);
        Phone::new(self.keys.get())
    }

    async fn enroll(&self, enrolling: Enrolling) -> Handset {
        const TTL_MS: i64 = 600_000;
        let Enrolling {
            policy,
            principal,
            confirm_key,
            grant,
            scope,
        } = enrolling;
        let enrollment_id = format!("enrollment-{}", &random_uuid()[..8]);
        let mut grants = vec![MobilePermission::Read];
        if grant.unwrap_or(policy.mode == DeviceMode::Commands) {
            grants.push(MobilePermission::Command);
        }
        let issued = self.credentials.issue(IssueOptions {
            principal: principal.to_owned(),
            scope: Some(scope.clone()),
            device: Some(DeviceBinding {
                enrollment_id: enrollment_id.clone(),
                audience: DeviceAudience::Mobile,
            }),
            mobile_permissions: Some(grants),
            ttl_ms: Some(TTL_MS),
            ..IssueOptions::default()
        });
        let issued = issued.await.unwrap();
        let (device, confirm) = (self.new_key(), self.new_key());
        let now = SystemClock.now();
        let record = DeviceRecord {
            enrollment_id: enrollment_id.clone(),
            principal: principal.to_owned(),
            credential_id: issued.credential.id.clone(),
            device_key: device.device_key,
            confirm_key: confirm_key.then(|| confirm.device_key.clone()),
            label: "phone".to_owned(),
            platform: "ios".to_owned(),
            app_version: "1.0.0".to_owned(),
            scope,
            policy,
            policy_revision: format!("policy-{}", &random_uuid()[..8]),
            created_at: iso_from_ms(now),
            last_seen_at: None,
            expires_at: iso_from_ms(now + TTL_MS),
            revoked_at: None,
            renewal: None,
            commands: None,
        };
        let added = self.registry.transaction(async |draft: &mut DeviceFile| {
            draft.devices.push(record);
            Ok(())
        });
        added.await.unwrap();
        Handset {
            token: issued.token,
            enrollment_id,
            credential_id: issued.credential.id,
            confirm,
        }
    }

    /// The enrollment as it is stored now.
    fn record(&self, phone: &Handset) -> DeviceRecord {
        let mut devices = self.registry.read().unwrap().devices.into_iter();
        let found = devices.find(|device| device.enrollment_id == phone.enrollment_id);
        found.expect("the enrollment")
    }

    /// The phone's credential as it is now.
    fn principal(&self, phone: &Handset) -> Principal {
        self.credentials.current(&phone.credential_id).unwrap()
    }

    /// The enrollment that `devices.setPolicy` answers with, for the owner.
    async fn set_policy(&self, phone: &Handset, policy: Json) -> Json {
        let params = json!({ "enrollmentId": phone.enrollment_id, "policy": policy });
        value(&self.call(&self.admin, "devices.setPolicy", params).await).clone()
    }

    async fn set_mode(&self, token: &str, phone: &Handset, mode: &str) -> Json {
        let params = json!({ "enrollmentId": phone.enrollment_id, "mode": mode });
        self.call(token, "devices.setMode", params).await
    }

    async fn ask_to(&self, phone: &Handset, kind: &str, target: Json, payload: Json) -> Json {
        let params = json!({ "kind": kind, "target": target, "payload": payload });
        self.call(&phone.token, "mobile.commandPrepare", params).await
    }

    async fn prepare(&self, phone: &Handset, kind: &str, target: Json, payload: Json) -> MobileCommandPresentation {
        let prepared = self.ask_to(phone, kind, target, payload).await;
        MobileCommandPresentation::parse(value(&prepared)).unwrap()
    }

    async fn submit(&self, phone: &Handset, params: &Json) -> Json {
        self.call(&phone.token, "mobile.commandSubmit", params.clone()).await
    }

    async fn get(&self, phone: &Handset, command_id: &Json) -> Json {
        let params = json!({ "commandId": command_id });
        self.call(&phone.token, "mobile.commandGet", params).await
    }

    /// The submission for `presentation`, signed by the phone's confirmation key.
    fn signed(&self, phone: &Handset, presentation: &MobileCommandPresentation) -> Json {
        self.signed_with(phone, presentation, Change::default())
    }

    fn signed_with(&self, phone: &Handset, presentation: &MobileCommandPresentation, change: Change<'_>) -> Json {
        let command_id = change.command_id.map_or_else(new_command_id, str::to_owned);
        let payload = change.payload.unwrap_or_else(|| presentation.payload.clone());
        let nonce = change.nonce.or(presentation.nonce.as_deref());
        let message = mobile_command_signing_message(&MobileSignedCommand {
            workspace_id: &self.workspace_id,
            enrollment_id: &phone.enrollment_id,
            command_id: &command_id,
            kind: &presentation.kind,
            presentation_revision: &presentation.presentation_revision,
            nonce: nonce.expect("a nonce"),
            target: &presentation.target,
            payload: &payload,
        });
        json!({
            "commandId": command_id,
            "kind": presentation.kind,
            "target": presentation.target,
            "presentationRevision": presentation.presentation_revision,
            "payload": payload,
            "signature": change.key.unwrap_or(&phone.confirm).sign(&message),
        })
    }

    async fn close(self) {
        self.daemon.close().await.unwrap();
        self.runtime.close();
    }
}

/// What to change of a submission.
#[derive(Default)]
struct Change<'a> {
    command_id: Option<&'a str>,
    nonce: Option<&'a str>,
    key: Option<&'a Phone>,
    payload: Option<IndexMap<String, String>>,
}

/// A credential of a desktop with these permissions, over every run.
async fn desktop(credentials: &CredentialStore, principal: &str, permissions: &[Permission]) -> Issued {
    let options = IssueOptions {
        principal: principal.to_owned(),
        permissions: Some(permissions.to_vec()),
        scope: Some(all()),
        ..IssueOptions::default()
    };
    credentials.issue(options).await.unwrap()
}

/// `vi.waitFor` of something that has to be asked.
async fn until(ready: impl AsyncFn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !ready().await {
        assert!(Instant::now() < deadline, "still not so after twenty seconds");
        sleep(Duration::from_millis(25)).await;
    }
}

fn new_command_id() -> String {
    random_uuid().replace('-', "")
}

fn approve() -> Json {
    json!({ "optionId": "approve" })
}

/// The result of a call that was answered.
#[track_caller]
fn value(response: &Json) -> &Json {
    assert_eq!(response["ok"], json!(true), "{response}");
    &response["result"]
}

/// The command was refused for `reason`, in the fixed words.
#[track_caller]
fn refused(response: &Json, reason: &str) {
    let error = json!({
        "code": "MOBILE_COMMAND_REFUSED",
        "message": MOBILE_COMMAND_REFUSED_MESSAGE,
        "details": { "retryable": false, "reason": reason },
    });
    assert_includes(response, json!({ "ok": false, "error": error }));
}

#[track_caller]
fn failed(response: &Json, code: &str) {
    assert_includes(response, json!({ "ok": false, "error": { "code": code } }));
}

#[track_caller]
fn not_supported(response: &Json, reason: &str) {
    let error = json!({ "code": "NOT_SUPPORTED", "details": { "reason": reason } });
    assert_includes(response, json!({ "ok": false, "error": error }));
}

fn hello() -> Json {
    json!({ "client": "t", "protocol": { "major": 2, "minor": 0 } })
}

/// The methods that `hello` names.
fn methods(hello: &Json) -> Vec<&str> {
    value(hello)["methods"].as_array().unwrap().iter().map(text).collect()
}

#[test]
fn are_absent_with_the_flag_off_no_device_source_no_method() {
    run(async {
        let f = Fixture::with(false).await;
        let hello = f.ask("hello", hello()).await;
        for method in MOBILE_COMMAND_METHODS {
            assert!(!methods(&hello).contains(method), "{method}");
            assert_eq!(f.ask(method, json!({})).await["ok"], json!(false), "{method}");
        }
        f.close().await;
    });
}

#[test]
fn refuse_a_read_only_enrollment_and_only_the_owner_can_enable_them() {
    run(async {
        let f = Fixture::start().await;
        let phone = f.enroll(Enrolling::of(DeviceMode::ReadOnly)).await;
        for method in MOBILE_COMMAND_METHODS {
            if *method != MOBILE_COMMAND_GET_METHOD {
                failed(&f.call(&phone.token, method, json!({})).await, "AUTH_FORBIDDEN");
            }
        }
        let offers = |session: &Json| {
            let capabilities = session["result"]["data"]["capabilities"].as_array().unwrap();
            capabilities.contains(&json!(MOBILE_COMMANDS_CAPABILITY))
        };
        let session = f.call(&phone.token, "mobile.session", json!({})).await;
        assert_includes(
            &value(&session)["data"],
            json!({ "mode": "read-only", "policy": { "mode": "read-only" } }),
        );
        assert!(!offers(&session), "{session}");
        // A device can never set its own policy.
        let commands = json!({ "mode": "commands" });
        let upgrade = json!({ "enrollmentId": phone.enrollment_id, "policy": commands });
        failed(
            &f.call(&phone.token, "devices.setPolicy", upgrade).await,
            "AUTH_FORBIDDEN",
        );
        // The owner can, and the revision moves.
        let before = f.record(&phone).policy_revision;
        let set = f.set_policy(&phone, commands.clone()).await;
        assert_includes(&set, json!({ "device": { "policy": { "mode": "commands" } } }));
        let fingerprint = text(&set["device"]["confirmKeyFingerprint"]);
        assert!(fingerprint.starts_with("sha256:"), "{fingerprint}");
        assert_ne!(f.record(&phone).policy_revision, before);
        // The device's own credential gained the command grant, and nothing else.
        let granted = f.principal(&phone);
        let mut held = Vec::from_iter(granted.mobile_permissions.unwrap());
        held.sort_by_key(|permission| permission.as_str());
        assert_eq!(held, [MobilePermission::Command, MobilePermission::Read]);
        assert!(granted.permissions.is_empty());
        let enabled = f.call(&phone.token, "mobile.session", json!({})).await;
        assert_includes(
            &value(&enabled)["data"],
            json!({ "mode": "read-only", "policy": { "mode": "commands" } }),
        );
        assert!(offers(&enabled), "{enabled}");
        // Without a confirmation key, commands cannot be enabled at all.
        let keyless = Enrolling {
            confirm_key: false,
            ..Enrolling::of(DeviceMode::ReadOnly)
        };
        let keyless = f.enroll(keyless).await;
        let upgrade = json!({ "enrollmentId": keyless.enrollment_id, "policy": commands });
        not_supported(&f.call(&f.admin, "devices.setPolicy", upgrade).await, "no-confirm-key");
        f.close().await;
    });
}

#[test]
fn set_mode_switches_the_mode_alone_a_toggle_from_a_stale_list_cannot_restore_withdrawn_artifact_bodies() {
    run(async {
        let f = Fixture::start().await;
        let phone = f.enroll(Enrolling::with_bodies(DeviceMode::ReadOnly)).await;
        // The owner's list, drawn while the grant stood...
        let listed = f.call(&f.admin, "devices.list", json!({})).await;
        let mut devices = value(&listed)["devices"].as_array().unwrap().iter();
        let listed = devices.find(|device| device["enrollmentId"] == json!(phone.enrollment_id));
        assert_eq!(listed.unwrap()["policy"]["artifactBodies"], json!("allowlisted"));
        // ...then the grant is withdrawn in another client...
        f.set_policy(&phone, json!({ "mode": "read-only", "artifactBodies": "none" }))
            .await;
        // ...and Allow commands and Make read-only, sent as devices.setMode, leave it withdrawn.
        let mut revision = f.record(&phone).policy_revision;
        for mode in ["commands", "read-only"] {
            let left = json!({ "mode": mode, "artifactBodies": "none" });
            let set = f.set_mode(&f.admin, &phone, mode).await;
            assert_includes(value(&set), json!({ "device": { "policy": left } }));
            let stored = f.record(&phone);
            assert_eq!(to_value(&stored.policy), left);
            // The policy revision moved, as for every change; the grant did not come back.
            assert_ne!(stored.policy_revision, revision);
            revision = stored.policy_revision;
            let held = f.principal(&phone).mobile_permissions.unwrap();
            assert_eq!(held.contains(&MobilePermission::Command), mode == "commands");
        }
        // A grant made after the list is kept the same way.
        f.set_policy(&phone, json!({ "mode": "read-only", "artifactBodies": "allowlisted" }))
            .await;
        let set = f.set_mode(&f.admin, &phone, "commands").await;
        let kept = json!({ "mode": "commands", "artifactBodies": "allowlisted" });
        assert_includes(value(&set), json!({ "device": { "policy": kept } }));
        f.close().await;
    });
}

#[test]
fn set_mode_is_the_owners_only_a_phone_cannot_call_it_and_it_keeps_set_policys_refusals() {
    run(async {
        let f = Fixture::start().await;
        let phone = f.enroll(Enrolling::of(DeviceMode::ReadOnly)).await;
        let hello = f.call(&f.admin, "hello", hello()).await;
        assert!(methods(&hello).contains(&"devices.setMode"));
        // A device credential is refused it, as every owner method, and changes nothing.
        let before = f.record(&phone);
        for mode in ["commands", "read-only"] {
            failed(&f.set_mode(&phone.token, &phone, mode).await, "AUTH_FORBIDDEN");
        }
        assert_eq!(f.record(&phone), before);
        // Without a confirmation key, commands cannot be enabled through it either.
        let keyless = Enrolling {
            confirm_key: false,
            ..Enrolling::of(DeviceMode::ReadOnly)
        };
        let keyless = f.enroll(keyless).await;
        not_supported(&f.set_mode(&f.admin, &keyless, "commands").await, "no-confirm-key");
        // It takes the mode and the enrollment, nothing else: no grant rides along.
        let riding = json!({
            "enrollmentId": phone.enrollment_id,
            "mode": "read-only",
            "artifactBodies": "allowlisted",
        });
        failed(&f.call(&f.admin, "devices.setMode", riding).await, "PROTOCOL_MESSAGE");
        let unknown = json!({ "enrollmentId": "enr_no_such_phone", "mode": "read-only" });
        failed(&f.call(&f.admin, "devices.setMode", unknown).await, "DEVICE_NOT_FOUND");
        f.close().await;
    });
}

#[test]
fn set_policy_still_replaces_the_whole_policy_a_caller_that_omits_artifact_bodies_withdraws_it() {
    run(async {
        let f = Fixture::start().await;
        let phone = f.enroll(Enrolling::with_bodies(DeviceMode::ReadOnly)).await;
        // What a v0.10.0 client sends to take the grant away, on this daemon.
        let set = f.set_policy(&phone, json!({ "mode": "commands" })).await;
        let left = json!({ "mode": "commands", "artifactBodies": "none" });
        assert_includes(&set, json!({ "device": { "policy": left } }));
        assert_eq!(to_value(&f.record(&phone).policy), left);
        f.close().await;
    });
}

#[test]
fn applies_a_confirmed_command_once_replays_the_receipt_and_refuses_a_changed_body_under_the_id() {
    run(async {
        let f = Fixture::start().await;
        let (run, other) = (f.parked().await, f.parked().await);
        let phone = f.enroll(Enrolling::of(DeviceMode::Commands)).await;
        let presentation = f.prepare(&phone, "cancel", run.on_run(), json!({})).await;
        assert_includes(
            &presentation,
            json!({
                "actionable": true,
                "consequence": { "key": "CANCEL_RUN" },
                "evidence": { "completeness": "complete" },
            }),
        );
        // Preparing changed nothing.
        assert_eq!(f.cancels(&run).await, 0);
        let params = f.signed(&phone, &presentation);
        let command_id = &params["commandId"];
        let submitted = f.submit(&phone, &params).await;
        let receipt = MobileCommandReceipt::parse(value(&submitted)).unwrap();
        assert_includes(
            &receipt,
            json!({
                "state": "resolved",
                "commandId": command_id,
                "outcome": "cancelled",
                "replayed": false,
                "runId": run.run_id,
                "attribution": { "principalId": "owner", "enrollmentId": phone.enrollment_id, "via": "mobile" },
            }),
        );
        assert_eq!(f.cancels(&run).await, 1);
        // The same submission again: the original receipt, and still one cancel.
        let again = f.submit(&phone, &params).await;
        assert_includes(
            value(&again),
            json!({ "state": "resolved", "replayed": true, "outcome": "cancelled" }),
        );
        assert_eq!(f.cancels(&run).await, 1);
        // A different command under the same id is refused, whatever it signs.
        let elsewhere = f.prepare(&phone, "cancel", other.on_run(), json!({})).await;
        let changed = Change {
            command_id: command_id.as_str(),
            ..Change::default()
        };
        let changed = f.signed_with(&phone, &elsewhere, changed);
        refused(&f.submit(&phone, &changed).await, "conflict");
        assert_eq!(f.cancels(&other).await, 0);
        // A copied bearer without the confirmation key cannot replay it either.
        let forged = Change {
            command_id: command_id.as_str(),
            key: Some(&f.new_key()),
            ..Change::default()
        };
        let forged = f.signed_with(&phone, &presentation, forged);
        refused(&f.submit(&phone, &forged).await, "signature");
        assert_eq!(f.cancels(&run).await, 1);
        // The lookup reads the receipt, for this enrollment only.
        let found = f.get(&phone, command_id).await;
        assert_includes(value(&found), json!({ "state": "resolved", "outcome": "cancelled" }));
        let second = f.enroll(Enrolling::of(DeviceMode::Commands)).await;
        let absent = f.get(&second, command_id).await;
        assert_eq!(value(&absent)["state"], json!("absent"));
        // Audited with its attribution.
        let mut audited: Vec<Json> = f.audit.records.borrow().iter().map(to_value).collect();
        audited.retain(|record| {
            record["operation"] == json!("mobile.commandSubmit") && record["event"] == json!("operation")
        });
        assert_includes(
            &audited[0],
            json!({
                "actor": { "principal": "owner", "credential": phone.credential_id },
                "target": {
                    "enrollmentId": phone.enrollment_id,
                    "commandId": command_id,
                    "kind": "cancel",
                    "via": "mobile",
                },
                "outcome": "succeeded",
                "reason": "cancelled",
            }),
        );
        let conflict = |record: &Json| record["outcome"] == json!("failed") && record["reason"] == json!("conflict");
        assert!(audited.iter().any(conflict), "{audited:?}");
        f.close().await;
    });
}

#[test]
fn requires_the_confirmation_keys_signature_over_this_nonce_and_this_revision() {
    run(async {
        let f = Fixture::start().await;
        let run = f.parked().await;
        let phone = f.enroll(Enrolling::of(DeviceMode::Commands)).await;
        let shown = || f.prepare(&phone, "cancel", run.on_run(), json!({}));
        // Another key.
        let presentation = shown().await;
        let other_key = Change {
            key: Some(&f.new_key()),
            ..Change::default()
        };
        let params = f.signed_with(&phone, &presentation, other_key);
        refused(&f.submit(&phone, &params).await, "signature");
        // The nonce was spent by that attempt: the right key over it is now refused too.
        refused(&f.submit(&phone, &f.signed(&phone, &presentation)).await, "nonce");
        // Another nonce.
        let presentation = shown().await;
        let other_nonce = Change {
            nonce: Some(&"a".repeat(43)),
            ..Change::default()
        };
        let params = f.signed_with(&phone, &presentation, other_nonce);
        refused(&f.submit(&phone, &params).await, "signature");
        // A revision that was never presented has no nonce.
        let presentation = shown().await;
        let unpresented = MobileCommandPresentation {
            presentation_revision: "mp1_never-presented".to_owned(),
            ..presentation.clone()
        };
        refused(&f.submit(&phone, &f.signed(&phone, &unpresented)).await, "nonce");
        // A signature without the field is not a submission at all.
        let mut unsigned = f.signed(&phone, &presentation);
        unsigned.as_object_mut().unwrap().shift_remove("signature");
        failed(&f.submit(&phone, &unsigned).await, "PROTOCOL_MESSAGE");
        assert_eq!(f.cancels(&run).await, 0);
        assert_eq!(f.status(&run.run_id).await, RunStatus::Paused);
        f.close().await;
    });
}

#[test]
fn refuses_a_presentation_that_went_stale_and_one_made_before_the_policy_changed() {
    run(async {
        let f = Fixture::start().await;
        let run = f.parked().await;
        let phone = f.enroll(Enrolling::of(DeviceMode::Commands)).await;
        let presentation = f.prepare(&phone, "cancel", run.on_run(), json!({})).await;
        // Cancelled on the desktop meanwhile: the phone's presentation no longer holds.
        let cancel = json!({ "target": f.target, "runId": run.run_id });
        value(&f.ask("operator.cancel", cancel).await);
        refused(&f.submit(&phone, &f.signed(&phone, &presentation)).await, "stale");
        assert_eq!(f.cancels(&run).await, 1);
        // Now there is nothing to confirm.
        let nothing = f.prepare(&phone, "cancel", run.on_run(), json!({})).await;
        assert_includes(&nothing, json!({ "actionable": false, "blocked": "not-available" }));
        // A policy change after a presentation spends its standing: the nonce is refused.
        let next = f.parked().await;
        let before = f.prepare(&phone, "cancel", next.on_run(), json!({})).await;
        f.set_policy(&phone, json!({ "mode": "commands" })).await;
        refused(&f.submit(&phone, &f.signed(&phone, &before)).await, "nonce");
        // Disabled again: the phone is refused outright.
        f.set_policy(&phone, json!({ "mode": "read-only" })).await;
        let cancel = f.ask_to(&phone, "cancel", next.on_run(), json!({})).await;
        failed(&cancel, "AUTH_FORBIDDEN");
        assert_eq!(f.cancels(&next).await, 0);
        // And its credential no longer holds the command grant.
        let held = Vec::from_iter(f.principal(&phone).mobile_permissions.unwrap());
        assert_eq!(held, [MobilePermission::Read]);
        f.close().await;
    });
}

#[test]
fn serves_only_the_catalog_launch_unknown_and_reserved_kinds_and_options_it_does_not_offer_are_refused() {
    run(async {
        let f = Fixture::start().await;
        let run = f.parked().await;
        let phone = f.enroll(Enrolling::of(DeviceMode::Commands)).await;
        let catalog = f.call(&phone.token, "mobile.catalog", json!({})).await;
        let catalog = MobileCatalogResult::parse(value(&catalog)).unwrap();
        let kinds: Vec<&str> = catalog.commands.iter().map(|command| command.kind.as_str()).collect();
        assert_eq!(kinds, ["answer", "cancel"]);
        assert!(catalog.launch.is_empty());
        let review = || json!({ "workflowId": f.review["workflowId"] });
        let ask = |kind, target| f.ask_to(&phone, kind, target, json!({}));
        refused(&ask("coordinator.ask", run.on_run()).await, "kind-reserved");
        refused(&ask("runs.revise", run.on_run()).await, "kind-unknown");
        // Launch keeps its name and is not served: no runtime authority a phone may hold exists yet.
        refused(&ask("launch", review()).await, "not-available");
        // Free text and extra members are not commands.
        let free_text = json!({ "reason": "free text" });
        let extra = f.ask_to(&phone, "cancel", run.on_run(), free_text).await;
        failed(&extra, "PROTOCOL_MESSAGE");
        let not_offered = json!({ "optionId": "not-offered" });
        let not_offered = f.ask_to(&phone, "answer", run.answer_target(), not_offered).await;
        assert_includes(
            value(&not_offered),
            json!({ "actionable": false, "blocked": "not-available" }),
        );
        // A submission of a reserved or unserved kind is refused before anything is read.
        for (kind, target, reason) in [
            ("coordinator.ask", run.on_run(), "kind-reserved"),
            ("launch", review(), "not-available"),
        ] {
            let params = json!({
                "commandId": new_command_id(),
                "kind": kind,
                "target": target,
                "payload": {},
                "presentationRevision": "mp1_x",
                "signature": "AAAA",
            });
            refused(&f.submit(&phone, &params).await, reason);
        }
        // The owner cannot pin a launch list either: it is refused, not stored for later.
        let pinned = json!({
            "workflowId": f.review["workflowId"],
            "workflowRevision": f.review["expectedWorkflowRevision"],
        });
        let pinning = json!({
            "enrollmentId": phone.enrollment_id,
            "policy": { "mode": "commands", "launch": [pinned] },
        });
        not_supported(
            &f.call(&f.admin, "devices.setPolicy", pinning).await,
            "launch-not-available",
        );
        assert_eq!(f.record(&phone).policy.launch, None);
        f.close().await;
    });
}

#[test]
fn cancels_a_run_in_scope_once_and_reports_what_the_log_says() {
    run(async {
        let f = Fixture::start().await;
        let run = f.parked().await;
        let phone = f.enroll(Enrolling::of(DeviceMode::Commands)).await;
        let cancel = || f.prepare(&phone, "cancel", run.on_run(), json!({}));
        let presentation = cancel().await;
        assert_includes(
            &presentation,
            json!({ "actionable": true, "consequence": { "key": "CANCEL_RUN" } }),
        );
        let params = f.signed(&phone, &presentation);
        assert_includes(
            value(&f.submit(&phone, &params).await),
            json!({ "state": "resolved", "outcome": "cancelled", "status": "cancelled" }),
        );
        assert_includes(
            value(&f.get(&phone, &params["commandId"]).await),
            json!({ "state": "resolved", "outcome": "cancelled" }),
        );
        assert_eq!(f.cancels(&run).await, 1);
        assert_includes(
            &cancel().await,
            json!({ "actionable": false, "blocked": "not-available" }),
        );
        f.close().await;
    });
}

#[test]
fn acts_with_the_device_credentials_own_grant_and_scope_never_combining_another_credentials() {
    run(async {
        let f = Fixture::start().await;
        let run = f.parked().await;
        // Synthetic fake authority: alice's desktop credential holds both permissions and covers the run.
        let both = [Permission::RunsRead, Permission::RunsControl, Permission::InputsAnswer];
        desktop(&f.credentials, "alice", &both).await;
        let both_refused = async |phone: &Handset, code: &str| {
            failed(&f.ask_to(phone, "cancel", run.on_run(), json!({})).await, code);
            failed(&f.ask_to(phone, "answer", run.answer_target(), approve()).await, code);
        };
        // The scope is on the phone, the permission only on the desktop credential: refused.
        let ungranted = Enrolling {
            principal: "alice",
            grant: Some(false),
            ..Enrolling::of(DeviceMode::Commands)
        };
        both_refused(&f.enroll(ungranted).await, "AUTH_FORBIDDEN").await;
        // The permission is on the phone, the scope only on the desktop credential: refused.
        let narrow = Enrolling {
            principal: "alice",
            scope: scope(Some(&["synthetic-other-workflow"]), RunScope::All),
            ..Enrolling::of(DeviceMode::Commands)
        };
        both_refused(&f.enroll(narrow).await, "RUN_NOT_FOUND").await;
        // Without that desktop credential, a phone whose own credential holds both acts by itself.
        let own = Enrolling {
            principal: "nobody",
            ..Enrolling::of(DeviceMode::Commands)
        };
        let own = f.enroll(own).await;
        let presentation = f.prepare(&own, "cancel", run.on_run(), json!({})).await;
        assert_eq!(f.cancels(&run).await, 0);
        let submitted = f.submit(&own, &f.signed(&own, &presentation)).await;
        assert_includes(
            value(&submitted),
            json!({
                "state": "resolved",
                "outcome": "cancelled",
                "attribution": { "principalId": "nobody", "enrollmentId": own.enrollment_id },
            }),
        );
        assert_eq!(f.answers(&run).await, 0);
        f.close().await;
    });
}

#[test]
fn checks_the_devices_own_grant_again_at_the_effect_boundary_under_the_runs_lease() {
    run(async {
        let f = Fixture::start().await;
        let run = f.parked().await;
        let phone = f.enroll(Enrolling::of(DeviceMode::Commands)).await;
        let presentation = f.prepare(&phone, "cancel", run.on_run(), json!({})).await;
        let withdrawn = Rc::new(Cell::new(false));
        // The cancel's own lease: the grant goes while it is taken, after every earlier check.
        let withdraw: Meanwhile = {
            let (credentials, id, withdrawn) = (f.credentials.clone(), phone.credential_id.clone(), withdrawn.clone());
            Box::new(move || {
                Box::pin(async move { withdrawn.set(credentials.set_device_command_grant(&id, false).await.unwrap()) })
            })
        };
        let lease = run_lease_resource(&run.run_id);
        f.leases.on_cancel.replace(Some((lease, withdraw)));
        let submitted = f.submit(&phone, &f.signed(&phone, &presentation)).await;
        failed(&submitted, "AUTH_FORBIDDEN");
        assert!(withdrawn.get());
        assert_eq!(f.cancels(&run).await, 0);
        assert_eq!(f.status(&run.run_id).await, RunStatus::Paused);
        f.close().await;
    });
}

mod gate_answers_stay_on_the_desktop {
    use pretty_assertions::assert_eq;

    use super::*;

    /// An option no gate offers: what the phone once asked for to learn a gate's options.
    const PROBE: &str = "orrery-phone-options";

    /// A presentation that offers nothing and has none of these words of the gate's author and none of
    /// these option ids, but for what the phone sent itself.
    #[track_caller]
    fn not_offered(response: &Json, words: &[&str], ids: &[&str], sent: &str) -> MobileCommandPresentation {
        let result = value(response);
        assert_includes(result, json!({ "actionable": false, "blocked": "not-available" }));
        for member in ["nonce", "expiresAt", "options"] {
            assert!(result.get(member).is_none(), "{member}: {response}");
        }
        let shown = response.to_string();
        let ids = ids.iter().filter(|id| **id != sent).map(|id| format!("{id:?}"));
        let words = words.iter().filter(|word| **word != sent);
        for word in words.map(|word| (*word).to_owned()).chain(ids) {
            assert!(!shown.contains(&word), "{word}: {shown}");
        }
        MobileCommandPresentation::parse(result).unwrap()
    }

    /// Every way a phone can ask about this gate's answer is refused `not-available` with no nonce, no
    /// option ids and none of the gate's own words, and changes nothing.
    async fn refuses_gate(f: &Fixture, workflow_id: &str, question: &str, options: [(&str, &str); 2]) {
        let run = f.parked_in(workflow_id).await;
        let phone = f.enroll(Enrolling::of(DeviceMode::Commands)).await;
        let commands = || {
            let records = f.audit.records.borrow();
            let named = records.iter().filter_map(|record| record.operation.as_deref());
            named
                .filter(|operation| operation.starts_with("mobile.command"))
                .count()
        };
        let before = (f.record(&phone), commands());
        let words = [question, options[0].1, options[1].1];
        let ids = options.map(|(id, _)| id);
        let ask = async |option: &str| {
            let payload = json!({ "optionId": option });
            let asked = f.ask_to(&phone, "answer", run.answer_target(), payload).await;
            not_offered(&asked, &words, &ids, option)
        };
        // The probe the phone made to learn a gate's options (an option the gate does not offer): the
        // same refusal, and none of the gate's ids.
        let probed = ask(PROBE).await;
        assert_eq!(probed.consequence.key, "ANSWER_RECORD_ONLY");
        // Each of the gate's own options, named directly: refused the same way.
        for (id, _) in options {
            ask(id).await;
        }
        // Nothing happened and nothing was kept: no answer, no command record, no audit entry.
        assert_eq!(f.answers(&run).await, 0);
        assert_eq!((f.record(&phone), commands()), before);
        // No nonce stands behind any of those presentations, so none can be submitted.
        let (chosen, nonce) = (options[0].0, "a".repeat(43));
        let submission = |payload: IndexMap<String, String>| {
            let change = Change {
                nonce: Some(&nonce),
                payload: Some(payload),
                ..Change::default()
            };
            f.signed_with(&phone, &probed, change)
        };
        let with_option = submission([("optionId".to_owned(), chosen.to_owned())].into());
        refused(&f.submit(&phone, &with_option).await, "nonce");
        // And a submission without an option is not a command at all.
        let without = submission(IndexMap::new());
        failed(&f.submit(&phone, &without).await, "PROTOCOL_MESSAGE");
        assert_eq!(f.answers(&run).await, 0);
        assert_eq!(f.status(&run.run_id).await, RunStatus::Paused);
        // The desktop still answers it.
        f.answer(&run, chosen).await;
        assert_eq!(f.answers(&run).await, 1);
    }

    #[test]
    fn refuses_allowlisted_ids_paired_with_custom_labels_the_probe_and_the_chosen_option_alike_with_no_nonce() {
        run(async {
            let f = Fixture::start().await;
            for (id, question, options) in GATES.into_iter().filter(|(id, ..)| *id != "canonical") {
                refuses_gate(&f, id, question, options).await;
            }
            f.close().await;
        });
    }

    #[test]
    fn refuses_a_gate_whose_labels_look_canonical_and_one_with_bare_ids_the_same_way() {
        run(async {
            let f = Fixture::start().await;
            for (id, question, options) in GATES.into_iter().filter(|(id, ..)| *id == "canonical") {
                refuses_gate(&f, id, question, options).await;
            }
            // `review` declares bare ids: its labels are its ids.
            let bare = [("approve", "approve"), ("reject", "reject")];
            refuses_gate(&f, "review", "Continue?", bare).await;
            f.close().await;
        });
    }

    #[test]
    fn gives_a_read_only_an_ungranted_an_out_of_scope_or_a_keyless_device_no_options() {
        run(async {
            let f = Fixture::start().await;
            let run = f.parked().await;
            let ask = async |enrolling: Enrolling| {
                let phone = f.enroll(enrolling).await;
                let asked = f.ask_to(&phone, "answer", run.answer_target(), json!({ "optionId": PROBE }));
                asked.await
            };
            let ungranted = Enrolling {
                grant: Some(false),
                ..Enrolling::of(DeviceMode::Commands)
            };
            let out_of_scope = Enrolling {
                scope: scope(Some(&["synthetic-other-workflow"]), RunScope::All),
                ..Enrolling::of(DeviceMode::Commands)
            };
            for (enrolling, code) in [
                (Enrolling::of(DeviceMode::ReadOnly), "AUTH_FORBIDDEN"),
                (ungranted, "AUTH_FORBIDDEN"),
                (out_of_scope, "RUN_NOT_FOUND"),
            ] {
                let response = ask(enrolling).await;
                failed(&response, code);
                assert!(!response.to_string().contains("approve"), "{response}");
            }
            // A phone with commands allowed but no confirmation key may prepare; it is refused the same
            // way as any other phone, and could never sign anyway.
            let keyless = Enrolling {
                confirm_key: false,
                ..Enrolling::of(DeviceMode::Commands)
            };
            not_offered(&ask(keyless).await, &["approve"], &["approve"], PROBE);
            assert_eq!(f.answers(&run).await, 0);
            f.close().await;
        });
    }
}

mod phone_gates {
    use pretty_assertions::{assert_eq, assert_ne};

    use super::*;

    fn release_gate() -> Json {
        json!({
            "shape": "continue-or-stop",
            "workflowId": "release",
            "stepName": "deploy",
            "continueOptionId": "ship",
            "stopOptionId": "halt",
        })
    }

    fn option(id: &str) -> Json {
        json!({ "optionId": id })
    }

    /// The gate of this run as `mobile.attention` lists it.
    async fn item(f: &Fixture, phone: &Handset, run: &Parked) -> Option<Json> {
        let listed = f.call(&phone.token, "mobile.attention", json!({})).await;
        let items = value(&listed)["data"]["items"].as_array().unwrap();
        let mut gates = items.iter().filter(|item| item["source"] == json!("gate"));
        gates.find(|item| item["runId"] == json!(run.run_id)).cloned()
    }

    /// The gate of this run as the desktop lists it.
    async fn listed(f: &Fixture, run: &Parked) -> Json {
        let listed = f.ask("inputs.list", json!({ "runId": run.run_id })).await;
        value(&listed)["inputs"][0].clone()
    }

    /// Nothing that could be confirmed, and no more of the gate than that.
    #[track_caller]
    fn not_offered(presentation: &MobileCommandPresentation) {
        assert!(!presentation.actionable);
        assert_eq!(to_value(&presentation.blocked), json!("not-available"));
        assert_eq!(presentation.nonce, None);
        assert_eq!(presentation.options, None);
        assert_eq!(presentation.phone_gate, None);
    }

    /// Resume on the desktop, as the person would, and wait for the run to finish.
    async fn resumed(f: &Fixture, run: &Parked) -> Json {
        value(&f.ask("runs.resume", run.on_run()).await);
        let ended = async || f.events(run, "run.completed").await.pop();
        until(async || ended().await.is_some()).await;
        ended().await.unwrap()
    }

    #[test]
    fn lists_a_marked_gate_with_its_verified_marker_for_a_phone_that_may_answer_it_and_the_desktop_says_so() {
        run(async {
            let f = Fixture::start().await;
            let run = f.parked_in("release").await;
            let phone = f.enroll(Enrolling::of(DeviceMode::Commands)).await;
            assert_eq!(item(&f, &phone, &run).await.unwrap()["phoneGate"], release_gate());
            // The desktop's inputs.list carries the same marker, beside the author's own text.
            let shown = listed(&f, &run).await;
            assert_includes(&shown, json!({ "question": PLANTED[0], "phoneGate": release_gate() }));
            // An unmarked gate has none, on either side.
            let review = f.parked().await;
            assert_eq!(item(&f, &phone, &review).await.unwrap().get("phoneGate"), None);
            assert_eq!(listed(&f, &review).await.get("phoneGate"), None);
            f.close().await;
        });
    }

    #[test]
    fn answers_continue_once_with_exactly_one_effect_and_the_run_goes_on_past_the_gate_when_resumed() {
        run(async {
            let f = Fixture::start().await;
            let run = f.parked_in("release").await;
            let phone = f.enroll(Enrolling::of(DeviceMode::Commands)).await;
            let shown = f.prepare(&phone, "answer", run.answer_target(), option("ship")).await;
            assert_includes(
                &shown,
                json!({
                    "actionable": true,
                    "consequence": { "key": "ANSWER_CONTINUE" },
                    "phoneGate": release_gate(),
                    "options": ["ship", "halt"],
                }),
            );
            assert!(shown.consequence.text.contains("continues past deploy"));
            assert_eq!(f.answers(&run).await, 0);
            let params = f.signed(&phone, &shown);
            let receipt = f.submit(&phone, &params).await;
            assert_includes(
                &MobileCommandReceipt::parse(value(&receipt)).unwrap(),
                json!({
                    "state": "resolved",
                    "kind": "answer",
                    "outcome": "recorded",
                    "replayed": false,
                    "runId": run.run_id,
                    "attribution": { "principalId": "owner", "enrollmentId": phone.enrollment_id, "via": "mobile" },
                }),
            );
            let answered = f.events(&run, "human.answered").await;
            assert_eq!(answered.len(), 1);
            assert_includes(&answered[0], json!({ "payload": { "answer": "ship" } }));
            assert_eq!(f.cancels(&run).await, 0);
            // Recorded, not resumed: the run is still parked until the desktop resumes it.
            assert_eq!(f.status(&run.run_id).await, RunStatus::Paused);
            // Again under the same id: the original receipt, and still one answer.
            let again = f.submit(&phone, &params).await;
            let original = json!({ "state": "resolved", "replayed": true, "outcome": "recorded" });
            assert_includes(value(&again), original);
            let found = f.get(&phone, &params["commandId"]).await;
            assert_includes(value(&found), json!({ "state": "resolved", "outcome": "recorded" }));
            assert_eq!(f.answers(&run).await, 1);
            // Answered: nothing to confirm any more.
            not_offered(&f.prepare(&phone, "answer", run.answer_target(), option("halt")).await);
            assert_includes(&resumed(&f, &run).await, json!({ "payload": { "outcome": "success" } }));
            assert_eq!(f.cancels(&run).await, 0);
            f.close().await;
        });
    }

    #[test]
    fn answers_stop_the_run_once_and_the_run_stops_at_the_gate_when_resumed() {
        run(async {
            let f = Fixture::start().await;
            let run = f.parked_in("release").await;
            let phone = f.enroll(Enrolling::of(DeviceMode::Commands)).await;
            let shown = f.prepare(&phone, "answer", run.answer_target(), option("halt")).await;
            let expected =
                json!({ "actionable": true, "consequence": { "key": "ANSWER_STOP" }, "phoneGate": release_gate() });
            assert_includes(&shown, expected);
            let receipt = f.submit(&phone, &f.signed(&phone, &shown)).await;
            assert_includes(value(&receipt), json!({ "state": "resolved", "outcome": "recorded" }));
            let answered = f.events(&run, "human.answered").await;
            assert_eq!(answered.len(), 1);
            assert_includes(&answered[0], json!({ "payload": { "answer": "halt" } }));
            // The phone's answer is the only effect: no cancel, no second answer.
            assert_eq!(f.cancels(&run).await, 0);
            assert_includes(
                &resumed(&f, &run).await,
                json!({ "payload": { "outcome": "cancelled" } }),
            );
            // The publish step never ran.
            let steps = f.events(&run, "step.scheduled").await;
            assert!(steps.iter().all(|step| step["payload"]["nodeId"] != json!("publish")));
            f.close().await;
        });
    }

    #[test]
    fn refuses_an_option_the_gate_does_not_declare_and_the_cancel_surface_is_unchanged() {
        run(async {
            let f = Fixture::start().await;
            let run = f.parked_in("release").await;
            let phone = f.enroll(Enrolling::of(DeviceMode::Commands)).await;
            not_offered(&f.prepare(&phone, "answer", run.answer_target(), approve()).await);
            let cancel = f.prepare(&phone, "cancel", run.on_run(), json!({})).await;
            assert_includes(
                &cancel,
                json!({ "actionable": true, "consequence": { "key": "CANCEL_RUN" } }),
            );
            assert_eq!(cancel.phone_gate, None);
            let receipt = f.submit(&phone, &f.signed(&phone, &cancel)).await;
            assert_includes(value(&receipt), json!({ "outcome": "cancelled" }));
            assert_eq!(f.answers(&run).await, 0);
            f.close().await;
        });
    }

    /// The other ways in which a gate can change under a phone are in orrery-dashboard's vectors
    /// (`mobile-commands.submitted`): there the gate is what the test says it is.
    #[test]
    fn refuses_a_gate_edited_after_it_was_read_at_prepare_and_at_submit() {
        run(async {
            let f = Fixture::start().await;
            let run = f.parked_in("release").await;
            let phone = f.enroll(Enrolling::of(DeviceMode::Commands)).await;
            let ask = async || f.prepare(&phone, "answer", run.answer_target(), option("ship")).await;
            // Its effects swapped after the phone read it, and then its marker gone: the definition is no
            // longer the one the run pinned, so the confirmed revision does not hold and nothing is offered.
            let swapped = RELEASE.replace("'halt'", "'other'").replace("'ship'", "'halt'");
            let swapped = swapped.replace("'other'", "'ship'");
            let unmarked = RELEASE.replace("    phone: continue-or-stop\n", "");
            for edited in [&swapped, &unmarked] {
                assert_ne!(edited, RELEASE);
                let shown = ask().await;
                assert!(shown.actionable);
                let edited = parse_workflow(edited, "release.yaml").unwrap();
                f.definitions.edited.replace(Some(edited));
                refused(&f.submit(&phone, &f.signed(&phone, &shown)).await, "stale");
                not_offered(&ask().await);
                assert_eq!(item(&f, &phone, &run).await.unwrap().get("phoneGate"), None);
                f.definitions.edited.take();
            }
            assert_eq!(f.answers(&run).await, 0);
            assert_eq!(f.status(&run.run_id).await, RunStatus::Paused);
            // A policy change between prepare and submit spends the nonce, as for any command.
            let shown = ask().await;
            f.set_policy(&phone, json!({ "mode": "commands" })).await;
            refused(&f.submit(&phone, &f.signed(&phone, &shown)).await, "nonce");
            assert_eq!(f.answers(&run).await, 0);
            f.close().await;
        });
    }

    #[test]
    fn never_gives_a_read_only_ungranted_keyless_or_out_of_scope_phone_the_marker() {
        run(async {
            let f = Fixture::start().await;
            let run = f.parked_in("release").await;
            let ungranted = Enrolling {
                grant: Some(false),
                ..Enrolling::of(DeviceMode::Commands)
            };
            let keyless = Enrolling {
                confirm_key: false,
                ..Enrolling::of(DeviceMode::Commands)
            };
            let out_of_scope = Enrolling {
                scope: scope(Some(&["review"]), RunScope::All),
                ..Enrolling::of(DeviceMode::Commands)
            };
            // The scoped-out phone does not see the item at all; the others see it with no marker. A
            // keyless phone could never sign: it is prepared nothing it could confirm.
            for (enrolling, seen, code) in [
                (Enrolling::of(DeviceMode::ReadOnly), true, Some("AUTH_FORBIDDEN")),
                (ungranted, true, Some("AUTH_FORBIDDEN")),
                (keyless, true, None),
                (out_of_scope, false, Some("RUN_NOT_FOUND")),
            ] {
                let phone = f.enroll(enrolling).await;
                let listed = f.call(&phone.token, "mobile.attention", json!({})).await;
                let listed = value(&listed).to_string();
                assert!(
                    !listed.contains("phoneGate") && !listed.contains("\"ship\""),
                    "{listed}"
                );
                assert_eq!(item(&f, &phone, &run).await.is_some(), seen);
                let asked = f.ask_to(&phone, "answer", run.answer_target(), option("ship")).await;
                match code {
                    Some(code) => failed(&asked, code),
                    None => not_offered(&MobileCommandPresentation::parse(value(&asked)).unwrap()),
                }
            }
            assert_eq!(f.answers(&run).await, 0);
            f.close().await;
        });
    }

    #[test]
    fn sends_none_of_the_authors_words_in_any_mobile_reply() {
        run(async {
            let f = Fixture::start().await;
            let mut replies = Vec::new();
            for (workflow_id, [on, stop]) in [("release", ["ship", "halt"]), ("prompted", ["go", "stop"])] {
                let run = f.parked_in(workflow_id).await;
                let phone = f.enroll(Enrolling::of(DeviceMode::Commands)).await;
                let gate = item(&f, &phone, &run).await.unwrap();
                assert_includes(&gate["phoneGate"], json!({ "continueOptionId": on }));
                for method in ["mobile.session", "mobile.attention", "mobile.runs", "mobile.catalog"] {
                    replies.push(f.call(&phone.token, method, json!({})).await);
                }
                replies.push(f.call(&phone.token, "mobile.run", run.on_run()).await);
                replies.push(f.ask_to(&phone, "answer", run.answer_target(), option(stop)).await);
                let shown = f.ask_to(&phone, "answer", run.answer_target(), option(on)).await;
                let params = f.signed(&phone, &MobileCommandPresentation::parse(value(&shown)).unwrap());
                let receipt = f.submit(&phone, &params).await;
                assert_includes(value(&receipt), json!({ "outcome": "recorded" }));
                replies.extend([shown, receipt, f.get(&phone, &params["commandId"]).await]);
                replies.push(f.call(&phone.token, "mobile.attention", json!({})).await);
                replies.push(f.call(&phone.token, "mobile.run", run.on_run()).await);
            }
            for reply in &replies {
                value(reply);
                let reply = reply.to_string();
                assert!(PLANTED.iter().all(|planted| !reply.contains(planted)), "{reply}");
            }
            f.close().await;
        });
    }
}

mod an_answer_recorded_by_an_earlier_build {
    use pretty_assertions::assert_eq;

    use super::*;

    /// The owner, who may do it all.
    fn owner(f: &Fixture) -> Rc<dyn RetryAuthority> {
        Rc::new(RetryAuthorityFn {
            principal_id: "owner".to_owned(),
            workspace_id: f.workspace_id.clone(),
            authorize: async |_: &Json| Ok(()),
        })
    }

    /// The guarded durable answer, as an earlier build gave it with the device's credential.
    struct Answers {
        control: Rc<ControlModel>,
        credential_id: String,
    }

    #[async_trait(?Send)]
    impl OperatorCommandEffects for Answers {
        async fn answer(&self, command: &OperatorAnswerCommand, guard: AnswerGuard) -> Result<()> {
            let answer = InputsAnswerParams {
                run_id: Some(command.run_id.clone()),
                resume: false,
                ..InputsAnswerParams::new(command.request_id.clone(), command.option_id.clone())
            };
            let call = AnswerCall {
                actor: Some(MutationActor {
                    principal_id: "owner".to_owned(),
                    credential_id: Some(self.credential_id.clone()),
                    via: None,
                }),
                authority: None,
                expected: Some(Rc::new(OperatorDecisionTarget {
                    run_id: command.run_id.clone(),
                    request_id: command.request_id.clone(),
                    step_run_id: command.step_run_id.clone(),
                    kind: OperatorDecisionKind::Decision,
                    guard: Some(guard),
                })),
            };
            self.control.answer_input(answer, call).await.map(drop)
        }

        async fn cancel(&self, _: &OperatorCancelCommand, _: CancelGuard) -> Result<()> {
            Err(OrreryError::plain("not a cancel"))
        }
    }

    /// The device record an earlier build wrote for a phone answer, before applying it: the command's
    /// digest, the nonce it was signed over and the gate's #474 revision as its basis. Gives the
    /// submission that build's phone would retry with, signed over that nonce.
    async fn legacy_answer(f: &Fixture, phone: &Handset, run: &Parked, option_id: &str) -> Json {
        let fields = |value: Json| from_value::<MobileCommandFields>(value).unwrap();
        let (target, payload) = (fields(run.answer_target()), fields(json!({ "optionId": option_id })));
        let presentation_revision = format!("mp1_{}", "L".repeat(43));
        let nonce = random_uuid().replace('-', "");
        let command_id = new_command_id();
        let record = DeviceCommandRecord {
            command_id: command_id.clone(),
            kind: "answer".to_owned(),
            digest: command_digest(MobileCommandKind::Answer, &target, &payload, &presentation_revision),
            nonce: nonce.clone(),
            presentation_revision: presentation_revision.clone(),
            basis: Some(run.presentation_revision.clone()),
            target: target.clone(),
            at: iso_from_ms(SystemClock.now()),
        };
        let recorded = f.registry.transaction(async |draft: &mut DeviceFile| {
            let mut devices = draft.devices.iter_mut();
            let device = devices.find(|device| device.enrollment_id == phone.enrollment_id);
            let device = device.expect("the enrollment");
            device.commands.get_or_insert_default().push(record);
            Ok(())
        });
        recorded.await.unwrap();
        let message = mobile_command_signing_message(&MobileSignedCommand {
            workspace_id: &f.workspace_id,
            enrollment_id: &phone.enrollment_id,
            command_id: &command_id,
            kind: "answer",
            presentation_revision: &presentation_revision,
            nonce: &nonce,
            target: &target,
            payload: &payload,
        });
        json!({
            "commandId": command_id,
            "kind": "answer",
            "target": target,
            "presentationRevision": presentation_revision,
            "payload": payload,
            "signature": phone.confirm.sign(&message),
        })
    }

    /// The device's records of commands under this id.
    fn recorded(f: &Fixture, phone: &Handset, params: &Json) -> usize {
        let commands = f.record(phone).commands.unwrap_or_default();
        let named = commands
            .iter()
            .filter(|record| params["commandId"] == json!(record.command_id));
        named.count()
    }

    fn key(phone: &Handset, params: &Json) -> String {
        idempotency_key(&phone.enrollment_id, text(&params["commandId"]))
    }

    #[test]
    fn refuses_an_unfinished_one_with_no_effect_and_keeps_it_readable() {
        run(async {
            let f = Fixture::start().await;
            let run = f.parked().await;
            let phone = f.enroll(Enrolling::of(DeviceMode::Commands)).await;
            let params = legacy_answer(&f, &phone, &run, "approve").await;
            // Retried after the upgrade, twice: refused, and nothing is claimed, answered or resumed.
            for _ in 0..2 {
                refused(&f.submit(&phone, &params).await, "not-available");
            }
            let unclaimed = async || {
                let key = key(&phone, &params);
                let found = f.commands.status(OperatorCommandKind::Answer, &key, &*owner(&f)).await;
                matches!(found.unwrap(), RetryLookup::Absent)
            };
            assert!(unclaimed().await);
            assert_eq!(f.answers(&run).await, 0);
            assert_eq!(f.status(&run.run_id).await, RunStatus::Paused);
            // The record stays, and the lookup reads it without applying anything.
            assert_eq!(recorded(&f, &phone, &params), 1);
            let found = f.get(&phone, &params["commandId"]).await;
            let receipt = MobileCommandReceipt::parse(value(&found)).unwrap();
            assert_includes(
                &receipt,
                json!({ "state": "in-progress", "commandId": params["commandId"], "kind": "answer" }),
            );
            assert!(unclaimed().await);
            assert_eq!(f.answers(&run).await, 0);
            // The desktop still answers the gate.
            f.answer(&run, "approve").await;
            assert_eq!(f.answers(&run).await, 1);
            f.close().await;
        });
    }

    #[test]
    fn keeps_one_recorded_for_a_gate_that_is_now_a_phone_gate_read_only_too() {
        run(async {
            let f = Fixture::start().await;
            let run = f.parked_in("release").await;
            let phone = f.enroll(Enrolling::of(DeviceMode::Commands)).await;
            let params = legacy_answer(&f, &phone, &run, "ship").await;
            refused(&f.submit(&phone, &params).await, "not-available");
            let key = key(&phone, &params);
            let claimed = f.commands.status(OperatorCommandKind::Answer, &key, &*owner(&f)).await;
            assert!(matches!(claimed.unwrap(), RetryLookup::Absent));
            assert_eq!(f.answers(&run).await, 0);
            assert_eq!(recorded(&f, &phone, &params), 1);
            // A phone gate answer the person confirms now is applied as usual.
            let shown = f.prepare(&phone, "answer", run.answer_target(), json!({ "optionId": "ship" }));
            let receipt = f.submit(&phone, &f.signed(&phone, &shown.await)).await;
            assert_includes(value(&receipt), json!({ "outcome": "recorded" }));
            assert_eq!(f.answers(&run).await, 1);
            f.close().await;
        });
    }

    #[test]
    fn reads_a_completed_ones_receipt_unchanged_and_read_only() {
        run(async {
            let f = Fixture::start().await;
            let run = f.parked().await;
            let phone = f.enroll(Enrolling::of(DeviceMode::Commands)).await;
            let params = legacy_answer(&f, &phone, &run, "approve").await;
            // The earlier build applied it through #474's keyed answer, under the phone's key.
            let command = OperatorAnswerCommand {
                presentation_revision: Some(run.presentation_revision.clone()),
                ..OperatorAnswerCommand::new(
                    run.run_id.clone(),
                    run.step_run_id.clone(),
                    run.request_id.clone(),
                    "approve".to_owned(),
                )
            };
            let effects = Rc::new(Answers {
                control: f.control.clone(),
                credential_id: phone.credential_id.clone(),
            });
            let retry = RetryOptions::keyed(key(&phone, &params));
            let settled = f.commands.answer(&command, retry, owner(&f), effects).await.unwrap();
            let RetryResult::Resolved { result, .. } = settled else {
                panic!("not settled: {settled:?}")
            };
            assert_eq!(result.outcome.as_str(), "recorded");
            assert_eq!(f.answers(&run).await, 1);
            let receipt = json!({
                "state": "resolved",
                "commandId": params["commandId"],
                "kind": "answer",
                "replayed": true,
                "outcome": "recorded",
                "runId": run.run_id,
                "attribution": { "principalId": "owner", "enrollmentId": phone.enrollment_id, "via": "mobile" },
            });
            let before = f.engine.stores().events.read(&run.run_id).await.unwrap().len();
            for _ in 0..2 {
                let replay = f.submit(&phone, &params).await;
                let mut replay = value(&replay).clone();
                MobileCommandReceipt::parse(&replay).unwrap();
                assert!(replay.as_object_mut().unwrap().shift_remove("asOf").is_some());
                assert_eq!(replay, receipt);
            }
            let found = f.get(&phone, &params["commandId"]).await;
            assert_includes(value(&found), receipt);
            assert_eq!(f.engine.stores().events.read(&run.run_id).await.unwrap().len(), before);
            assert_eq!(recorded(&f, &phone, &params), 1);
            f.close().await;
        });
    }
}

#[test]
fn holds_submissions_to_their_own_allowance() {
    run(async {
        let f = Fixture::start().await;
        let phone = f.enroll(Enrolling::of(DeviceMode::Commands)).await;
        let junk = json!({
            "commandId": new_command_id(),
            "kind": "nope",
            "target": {},
            "payload": {},
            "presentationRevision": "x",
            "signature": "AAAA",
        });
        let mut limited = 0;
        for _ in 0..12 {
            let reply = f.submit(&phone, &junk).await;
            limited += usize::from(reply["error"]["code"] == json!("MOBILE_RATE_LIMITED"));
        }
        assert!(limited > 0);
        f.close().await;
    });
}
