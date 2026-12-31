//! What a phone may do (#476): packages/daemon/test/mobile-commands.test.ts.
//!
//! The mobile command surface through the real authenticated daemon, the file retry journal, the file
//! device registry, the real engine and the file run store: a phone answers a durable gate and cancels
//! a run, each confirmed with its enrolled confirmation key over the daemon's nonce and authorized by
//! the device's own credential alone, and nothing else. Launch is refused.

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
use orrery_auth::devices::{ArtifactBodies, DeviceFile, DeviceMode, DevicePolicyRecord, DeviceRecord, DeviceRegistry};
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
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_control::execution_runtime::{DaemonExecutionRuntime, ExecutionRuntimeOptions};
use orrery_control::operator_commands::{OperatorCommandModel, OperatorCommandRuns};
use orrery_core::config::parse_orrery_config;
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::parse_workflow;
use orrery_engine::orchestrator::{Orchestrator as Engine, OrchestratorOptions};
use orrery_js::json::to_value;
use orrery_model::admission_retry::AdmissionRetryFaults;
use orrery_model::{OrreryEvent, RunState, RunStatus};
use orrery_plan::MemoryAdmissionStore;
use orrery_protocol::generated::operator_mutations::OPERATOR_MUTATION_CONTRACTS;
use orrery_protocol::mobile::*;
use orrery_reads::read_model::ReadModel;
use orrery_run::human_input::PausingHumanInput;
use orrery_run::live_input::LiveExecution as _;
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_run::orchestrator::{Orchestrator, SessionFactory, SessionOrigin, run_lease_resource};
use orrery_schema::Parse as _;
use orrery_server::{DaemonHandle, DaemonOptions, DevicesSource, MethodSources, OperatorSources, start_daemon};
use orrery_store::{FileRetryClaimStore, Lease, LeaseRequest, LeaseStore, RetryClaimStoreOptions, Stores, file_stores};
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
        execution_failed: Rc::new(|_| {}),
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
}

impl Parked {
    fn on_run(&self) -> Json {
        json!({ "runId": self.run_id })
    }

    fn answer_target(&self) -> Json {
        json!({ "runId": self.run_id, "stepRunId": self.step_run_id, "requestId": self.request_id })
    }

    /// The desktop's answer to it.
    fn decision(&self) -> Json {
        json!({
            "lifetime": "durable",
            "runId": self.run_id,
            "requestId": self.request_id,
            "stepRunId": self.step_run_id,
            "optionId": "approve",
            "resume": false,
        })
    }
}

struct Fixture {
    daemon: DaemonHandle,
    engine: Rc<Engine>,
    leases: Rc<Leases>,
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
    command: Json,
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
        let stores = Stores {
            leases: leases.clone(),
            ..stores
        };
        let review = parse_workflow(REVIEW, "review.yaml").unwrap();
        let mut workflows = WorkflowRegistry::default();
        workflows.register(parse_workflow(PROGRAM, "program.yaml").unwrap());
        workflows.register(review);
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
        sources.control = Some(Rc::new(ControlModel::new(ControlModelOptions {
            orchestrator: engine.clone(),
            reads: reads.clone(),
            generations: None,
            permissions_file: None,
            config: None,
            clock: None,
        })));
        sources.reads = Some(reads);
        sources.source = Some(source.clone());
        sources.admission_retries = Some(Rc::new(admissions(&engine, &generations, &claims, &runtime)));
        let commands = OperatorCommandModel::new(claims, Rc::new(Runs(engine.clone())));
        sources.operator_commands = Some(Rc::new(commands.unwrap()));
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
            leases,
            runtime,
            credentials,
            registry,
            audit,
            workspace_id,
            owner,
            admin,
            target: Json::Null,
            command: Json::Null,
            keys: Cell::new(0),
            _dir: dir,
        };
        let discovered = fixture.ask("operator.discover", json!({})).await;
        fixture.target = value(&discovered)["target"].clone();
        let params = json!({ "target": fixture.target, "purpose": "workflow", "workflowId": "review", "vars": {} });
        let preflight = fixture.ask("operator.preflight", params).await;
        let preflight = value(&preflight);
        fixture.command = json!({
            "workflowId": preflight["workflowId"],
            "workflowVersion": preflight["workflowVersion"],
            "expectedWorkflowRevision": preflight["expectedWorkflowRevision"],
            "expectedConfigGeneration": preflight["expectedConfigGeneration"],
            "vars": {},
        });
        fixture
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

    async fn parked(&self) -> Parked {
        let params = json!({
            "target": self.target,
            "command": self.command,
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
            run_id,
        }
    }

    /// The events of a run that are of this kind.
    async fn events(&self, run: &Parked, kind: &str) -> Vec<Json> {
        let events = self.engine.stores().events.read(&run.run_id).await.unwrap();
        let events = events.iter().map(to_value);
        events.filter(|event| event["type"] == json!(kind)).collect()
    }

    async fn answers(&self, run: &Parked) -> Vec<Json> {
        self.events(run, "human.answered").await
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
fn answers_a_durable_gate_once_replays_the_receipt_and_refuses_a_changed_body_under_the_id() {
    run(async {
        let f = Fixture::start().await;
        let run = f.parked().await;
        let phone = f.enroll(Enrolling::of(DeviceMode::Commands)).await;
        let presentation = f.prepare(&phone, "answer", run.answer_target(), approve()).await;
        assert_includes(
            &presentation,
            json!({
                "actionable": true,
                "consequence": { "key": "ANSWER_RECORD_ONLY" },
                "evidence": { "completeness": "complete" },
                "options": ["approve", "reject"],
            }),
        );
        assert!(!presentation.consequence.text.contains("Continue?"));
        // Preparing changed nothing.
        assert!(f.answers(&run).await.is_empty());
        let params = f.signed(&phone, &presentation);
        let command_id = &params["commandId"];
        let submitted = f.submit(&phone, &params).await;
        let receipt = MobileCommandReceipt::parse(value(&submitted)).unwrap();
        assert_includes(
            &receipt,
            json!({
                "state": "resolved",
                "commandId": command_id,
                "outcome": "recorded",
                "replayed": false,
                "runId": run.run_id,
                "attribution": { "principalId": "owner", "enrollmentId": phone.enrollment_id, "via": "mobile" },
            }),
        );
        let answers = f.answers(&run).await;
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0]["payload"]["answer"], json!("approve"));
        // The same submission again: the original receipt, and still one answer.
        let again = f.submit(&phone, &params).await;
        assert_includes(
            value(&again),
            json!({ "state": "resolved", "replayed": true, "outcome": "recorded" }),
        );
        assert_eq!(f.answers(&run).await.len(), 1);
        // A different command under the same id is refused, whatever it signs.
        let changed = Change {
            command_id: command_id.as_str(),
            payload: Some([("optionId".to_owned(), "reject".to_owned())].into()),
            ..Change::default()
        };
        let changed = f.signed_with(&phone, &presentation, changed);
        refused(&f.submit(&phone, &changed).await, "conflict");
        // A copied bearer without the confirmation key cannot replay it either.
        let forged = Change {
            command_id: command_id.as_str(),
            key: Some(&f.new_key()),
            ..Change::default()
        };
        let forged = f.signed_with(&phone, &presentation, forged);
        refused(&f.submit(&phone, &forged).await, "signature");
        assert_eq!(f.answers(&run).await.len(), 1);
        // The lookup reads the receipt, for this enrollment only.
        let found = f.get(&phone, command_id).await;
        assert_includes(value(&found), json!({ "state": "resolved", "outcome": "recorded" }));
        let other = f.enroll(Enrolling::of(DeviceMode::Commands)).await;
        let absent = f.get(&other, command_id).await;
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
                    "kind": "answer",
                    "via": "mobile",
                },
                "outcome": "succeeded",
                "reason": "recorded",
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
        let shown = || f.prepare(&phone, "answer", run.answer_target(), approve());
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
        assert!(f.answers(&run).await.is_empty());
        f.close().await;
    });
}

#[test]
fn refuses_a_presentation_that_went_stale_and_one_made_before_the_policy_changed() {
    run(async {
        let f = Fixture::start().await;
        let run = f.parked().await;
        let phone = f.enroll(Enrolling::of(DeviceMode::Commands)).await;
        let presentation = f.prepare(&phone, "answer", run.answer_target(), approve()).await;
        // Answered on the desktop meanwhile: the phone's presentation no longer holds.
        let answer = json!({ "target": f.target, "decision": run.decision() });
        value(&f.ask("operator.answer", answer).await);
        refused(&f.submit(&phone, &f.signed(&phone, &presentation)).await, "stale");
        assert_eq!(f.answers(&run).await.len(), 1);
        // Now there is nothing to confirm.
        let nothing = f.prepare(&phone, "answer", run.answer_target(), approve()).await;
        assert_includes(&nothing, json!({ "actionable": false, "blocked": "not-available" }));
        // A policy change after a presentation spends its standing: the nonce is refused.
        let next = f.parked().await;
        let before = f.prepare(&phone, "answer", next.answer_target(), approve()).await;
        f.set_policy(&phone, json!({ "mode": "commands" })).await;
        refused(&f.submit(&phone, &f.signed(&phone, &before)).await, "nonce");
        // Disabled again: the phone is refused outright.
        f.set_policy(&phone, json!({ "mode": "read-only" })).await;
        let cancel = f.ask_to(&phone, "cancel", next.on_run(), json!({})).await;
        failed(&cancel, "AUTH_FORBIDDEN");
        assert!(f.answers(&next).await.is_empty());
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
        let review = || json!({ "workflowId": f.command["workflowId"] });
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
            "workflowId": f.command["workflowId"],
            "workflowRevision": f.command["expectedWorkflowRevision"],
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
        assert_eq!(f.events(&run, "run.cancelled").await.len(), 1);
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
        assert!(f.events(&run, "run.cancelled").await.is_empty());
        let submitted = f.submit(&own, &f.signed(&own, &presentation)).await;
        assert_includes(
            value(&submitted),
            json!({
                "state": "resolved",
                "outcome": "cancelled",
                "attribution": { "principalId": "nobody", "enrollmentId": own.enrollment_id },
            }),
        );
        assert!(f.answers(&run).await.is_empty());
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
        assert!(f.events(&run, "run.cancelled").await.is_empty());
        assert_eq!(f.status(&run.run_id).await, RunStatus::Paused);
        f.close().await;
    });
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
