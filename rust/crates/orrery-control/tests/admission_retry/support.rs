//! packages/engine/test/admission-execution-fixture.ts and the model over it: the engine's own
//! orchestrator, configuration generations and admission services, with a workflow that does one thing
//! and then waits for a person.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use orrery_admission::admission_execution::{AdmissionExecutionPolicy, AdmissionExecutionRuntime};
use orrery_admission::admission_retry::RegisteredRetryClaims;
use orrery_admission::checkpoint_admission::CheckpointAdmissionService;
use orrery_admission::configuration_generation::{ConfigurationGenerations, GenerationAssets, GenerationOptions};
use orrery_admission::direct_admission::DirectAdmissionService;
use orrery_admission::program::{RequestSubmissionOptions, RequestSubmissionService};
use orrery_auth::guard::{Authorizer, AuthorizerOptions};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Grant, Permission, Principal, PrincipalKind, ResourceScope, RunScope};
use orrery_auth::resources::{ResourceResolver, RunFacts};
use orrery_base::{Json, JsonObject, LocalBoxFuture, OrreryError, Promise, Resolver, Result, Work, json, system_clock};
use orrery_contracts::agents::{AgentRegistry, AgentSession, OpenSessionOptions};
use orrery_control::admission_retry::{
    AdmissionRetryModel, AdmissionRetryOptions, CredentialAuthorities, PrincipalAdmissionAuthority, SubmissionReceipts,
};
use orrery_control::principals::LivePrincipal;
use orrery_control::request_submission::{ExecuteRun, PrincipalSubmissionAuthority, ResumeAuthority};
use orrery_control::runtime_activity::{ActivitySnapshot, RuntimeActivity};
use orrery_core::canonical_json;
use orrery_core::config::parse_orrery_config;
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::parse_workflow;
use orrery_engine::executors::builtin_executors;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_model::MutationActor;
use orrery_model::admission_retry::{
    AdmissionRetryFaults, FreshValidation, RetryClaim, RetryClaimFinder, RetryClaimStore, RetryOperationKind,
    RetryOptions, RetryRecord, RetryResult, RetryScope, RetryTombstones,
};
use orrery_model::submission::{DirectAdmissionCommand, DirectAdmissionResult, SubmissionAuthority};
use orrery_plan::MemoryAdmissionStore;
use orrery_protocol::ProtocolFault;
use orrery_run::human_input::PausingHumanInput;
use orrery_run::model::WorkflowRegistry;
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin};
use orrery_run::step::{NodeExecutor, NodeExecutorRegistry, StepContext, StepOutcome};
use orrery_store::admission_retry_store::{FileRetryClaimStore, RetryClaimStoreOptions};
use orrery_store::{Stores, file_stores, memory_stores};
use orrery_testkit::claims::MemoryRetryClaims;
use orrery_testkit::{TempWorkspace, until};

pub const WORKFLOW: &str = "admission-fence";

pub fn actor() -> MutationActor {
    MutationActor {
        credential_id: Some("admission-credential".into()),
        ..MutationActor::new("admission-owner".into())
    }
}

/// The code of a refusal: the protocol's, or the error's own.
#[track_caller]
pub fn code<T>(answer: Result<T>) -> String {
    let error = answer.err().expect("a refusal");
    match ProtocolFault::of(&error) {
        Some(fault) => fault.code.as_str().to_owned(),
        None => error.code().as_str().to_owned(),
    }
}

#[track_caller]
pub fn run_of(receipt: &RetryResult<DirectAdmissionResult>) -> String {
    match receipt.result() {
        Some(DirectAdmissionResult::Accepted { run_id, .. }) => run_id.clone(),
        other => panic!("not accepted: {other:?}"),
    }
}

/// A credential of `id` for every workflow.
pub fn principal(id: &str, permissions: &[Permission]) -> Principal {
    Principal {
        id: id.into(),
        kind: PrincipalKind::Credential,
        credential_id: None,
        permissions: permissions.iter().copied().collect(),
        scope: ResourceScope {
            workflows: Grant::All,
            runs: RunScope::Owned,
            plans: None,
        },
        secrets: None,
        capabilities: None,
        disclosures: None,
        feedback_secrets: None,
        expires_at: None,
        device: None,
        mobile_permissions: None,
    }
}

/// A caller whose grants a test changes.
#[derive(Clone)]
pub struct Live(Rc<RefCell<Principal>>);

impl Live {
    pub fn new(principal: Principal) -> Self {
        Live(Rc::new(RefCell::new(principal)))
    }

    pub fn change(&self, change: impl FnOnce(&mut Principal)) {
        change(&mut self.0.borrow_mut());
    }

    pub fn permit(&self, permissions: &[Permission]) {
        self.change(|own| own.permissions = permissions.iter().copied().collect());
    }

    /// What submitting a Request takes: the right to write plans, which only an unrestricted scope has.
    pub fn permit_submissions(&self) {
        self.change(|own| own.scope.runs = RunScope::All);
        self.permit(&[Permission::RunsStart, Permission::PlanWrite]);
    }

    pub fn read(&self) -> LivePrincipal {
        let own = self.clone();
        Rc::new(move || {
            let principal = own.0.borrow().clone();
            Box::pin(async move { Ok(principal) })
        })
    }
}

struct NoResources;

#[async_trait(?Send)]
impl ResourceResolver for NoResources {
    async fn run(&self, _: &str) -> Result<Option<RunFacts>> {
        Ok(None)
    }
    async fn input_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn artifact_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn claim_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn workflow_exists(&self, _: &str) -> bool {
        true
    }
}

pub fn authorizer(ownership: OwnershipStore) -> Rc<Authorizer> {
    Authorizer::new(AuthorizerOptions::new(Rc::new(NoResources), ownership))
}

struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("this test opens no agent"))
    }
}

/// `custom:effect`: counts how often it ran.
struct Effect(Rc<Cell<usize>>);

#[async_trait(?Send)]
impl NodeExecutor for Effect {
    fn node_type(&self) -> &str {
        "custom:effect"
    }
    async fn execute(&self, _: Rc<dyn StepContext>) -> Result<StepOutcome> {
        self.0.set(self.0.get() + 1);
        Ok(StepOutcome::completed_data(JsonObject::new()))
    }
}

/// Every admitted run may be driven.
struct Authorized;

#[async_trait(?Send)]
impl AdmissionExecutionRuntime for Authorized {
    async fn authorize(&self, _: &AdmissionExecutionPolicy) -> Result<()> {
        Ok(())
    }
}

/// Holds the next read of a claim until the test lets it go.
struct Gate {
    enter: Resolver<()>,
    finish: Promise<()>,
    fails: bool,
}

/// The claim store, whose reads a test counts and holds up.
pub struct Claims {
    pub store: Rc<dyn RetryClaimStore>,
    pub reads: Cell<usize>,
    gate: RefCell<Option<Gate>>,
    /// The read that was held up went on.
    pub settled: Cell<bool>,
}

impl Claims {
    /// Hold the next read. The answers: it was entered, and let it finish.
    pub fn hold(&self, fails: bool) -> (Promise<()>, impl FnOnce() + 'static) {
        let (entered, enter) = Promise::with_resolver();
        let (finish, release) = Promise::with_resolver();
        self.gate.replace(Some(Gate { enter, finish, fails }));
        (entered, move || release.resolve(()))
    }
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
        self.store.claim(scope, key, command, canonical, validate_fresh).await
    }
    async fn read(&self, operation_id: &str) -> Result<Option<RetryRecord>> {
        self.reads.set(self.reads.get() + 1);
        let gate = self.gate.take();
        if let Some(gate) = gate {
            gate.enter.resolve(());
            gate.finish.await;
            self.settled.set(true);
            if gate.fails {
                return Err(OrreryError::plain("original verification failure"));
            }
        }
        self.store.read(operation_id).await
    }
    async fn lock(&self, operation_id: &str, action: Work<'_>) -> Result<()> {
        self.store.lock(operation_id, action).await
    }
    async fn write(&self, record: &RetryRecord) -> Result<()> {
        self.store.write(record).await
    }
    async fn batch(&self) -> Result<Vec<String>> {
        self.store.batch().await
    }
    fn finder(&self) -> Option<&dyn RetryClaimFinder> {
        self.store.finder()
    }
    fn tombstones(&self) -> Option<&dyn RetryTombstones> {
        self.store.tombstones()
    }
}

/// The submission service, and the actors whose authority the steps of its receipts ran with.
pub struct Requests {
    pub service: RequestSubmissionService,
    pub actors: RefCell<Vec<MutationActor>>,
}

#[async_trait(?Send)]
impl SubmissionReceipts for Requests {
    async fn with_retry_authority(&self, authority: Rc<dyn SubmissionAuthority>, work: Work<'_>) -> Result<()> {
        self.actors.borrow_mut().push(authority.actor().clone());
        self.service.with_retry_authority(authority, work()).await
    }
}

type Execute = dyn Fn(String) -> LocalBoxFuture<'static, Result<()>>;

pub type Failed = Rc<RefCell<Vec<(String, String)>>>;

pub struct Scene {
    _dir: TempWorkspace,
    pub orchestrator: Rc<Orchestrator>,
    pub stores: Rc<Stores>,
    /// How often the workflow's one effect happened.
    pub effects: Rc<Cell<usize>>,
    pub claims: Rc<Claims>,
    /// The claims themselves, when they are in memory.
    pub memory: Rc<MemoryRetryClaims>,
    pub registered: Rc<RegisteredRetryClaims>,
    pub requests: Rc<Requests>,
    pub direct: Rc<DirectAdmissionService>,
    pub live: Live,
    pub authority: Rc<PrincipalAdmissionAuthority>,
    pub activity: RuntimeActivity,
    execute: ExecuteRun,
    pub executed: Rc<RefCell<Vec<String>>>,
    /// The runs whose dispatch failed, each with the error's message.
    pub failed: Failed,
    pub model: AdmissionRetryModel,
}

impl Scene {
    /// Everything in memory, and admitted runs driven by the engine.
    pub async fn new() -> Scene {
        Self::with(false, None).await
    }

    /// The stores and the claims in files, as a daemon has them.
    pub async fn on_disk() -> Scene {
        Self::with(true, None).await
    }

    /// The same, with `execute` in place of driving the run.
    pub async fn executing(execute: impl Fn(String) -> LocalBoxFuture<'static, Result<()>> + 'static) -> Scene {
        Self::with(true, Some(Rc::new(execute))).await
    }

    async fn with(on_disk: bool, execute: Option<Rc<Execute>>) -> Scene {
        let dir = TempWorkspace::new();
        let store_dir = dir.path().join("store").to_str().unwrap().to_owned();
        let stores = if on_disk {
            file_stores(&store_dir, None, None).unwrap()
        } else {
            memory_stores(None)
        };
        let effects = Rc::new(Cell::new(0));
        let (orchestrator, generations) = runtime(stores, effects.clone()).await;
        let stores = orchestrator.stores().clone();

        let memory = Rc::new(MemoryRetryClaims::default());
        let store: Rc<dyn RetryClaimStore> = if on_disk {
            let options = RetryClaimStoreOptions {
                store_dir,
                execution: stores.execution.clone(),
                faults: Rc::new(AdmissionRetryFaults),
                limits: None,
                lock_timeout_ms: None,
            };
            Rc::new(FileRetryClaimStore::new(options).unwrap())
        } else {
            memory.clone()
        };
        let claims = Rc::new(Claims {
            store,
            reads: Cell::default(),
            gate: RefCell::default(),
            settled: Cell::default(),
        });
        let registered = Rc::new(RegisteredRetryClaims::new(
            claims.clone(),
            Rc::new(AdmissionRetryFaults),
        ));
        let direct = DirectAdmissionService::new(stores.clone(), registered.clone(), generations.clone());
        let service = RequestSubmissionService::new(RequestSubmissionOptions {
            stores: stores.clone(),
            clock: system_clock(),
            admissions: Rc::new(MemoryAdmissionStore::default()),
            launches: generations,
            retries: Some(registered.clone()),
        });
        let requests = Rc::new(Requests {
            service: service.unwrap(),
            actors: RefCell::default(),
        });
        let live = Live::new(principal(
            &actor().principal_id,
            &[Permission::RunsStart, Permission::RunsRead],
        ));
        let ownership = OwnershipStore::open(dir.path().join("ownership.json")).unwrap();
        let authority = Rc::new(PrincipalAdmissionAuthority {
            workspace_id: "admission-workspace".into(),
            actor: actor(),
            principal: live.read(),
            authorizer: authorizer(ownership),
        });
        let activity = RuntimeActivity::new();
        let idle = || {
            Ok(ActivitySnapshot {
                available: true,
                active: Vec::new(),
            })
        };
        activity.bind(idle, || false).unwrap();
        let executed = Rc::new(RefCell::new(Vec::new()));
        let (ran, engine) = (executed.clone(), orchestrator.clone());
        let execute: ExecuteRun = Rc::new(move |run_id: String, _: ResumeAuthority| {
            ran.borrow_mut().push(run_id.clone());
            match &execute {
                Some(execute) => execute(run_id),
                None => {
                    let engine = engine.clone();
                    Box::pin(async move { engine.run(&run_id).await.map(drop) })
                }
            }
        });
        let failed = Failed::default();
        let parts = Parts {
            orchestrator: &orchestrator,
            registered: &registered,
            requests: &requests,
            direct: &Rc::new(direct.unwrap()),
            activity: &activity,
            execute: &execute,
            failed: &failed,
        };
        Scene {
            model: AdmissionRetryModel::new(parts.options(None)),
            direct: parts.direct.clone(),
            _dir: dir,
            orchestrator,
            stores,
            effects,
            claims,
            memory,
            registered,
            requests,
            live,
            authority,
            activity,
            execute,
            executed,
            failed,
        }
    }

    /// The model of a daemon that offers checkpoint attempts.
    pub fn with_checkpoints(&self) -> AdmissionRetryModel {
        let checkpoints = CheckpointAdmissionService::new(self.orchestrator.clone(), self.registered.clone());
        let parts = Parts {
            orchestrator: &self.orchestrator,
            registered: &self.registered,
            requests: &self.requests,
            direct: &self.direct,
            activity: &self.activity,
            execute: &self.execute,
            failed: &self.failed,
        };
        AdmissionRetryModel::new(parts.options(Some(Rc::new(checkpoints.unwrap()))))
    }

    pub fn authorities(&self) -> CredentialAuthorities {
        CredentialAuthorities {
            direct: (*self.authority).clone(),
            execution: None,
        }
    }

    pub fn submitter(&self) -> Rc<PrincipalSubmissionAuthority> {
        Rc::new(PrincipalSubmissionAuthority {
            workspace_id: self.authority.workspace_id.clone(),
            principal: self.live.read(),
            authorizer: self.authority.authorizer.clone(),
            actor: actor(),
        })
    }

    /// Every receipt that was being verified is, and every run being driven has ended or waits.
    pub async fn idle(&self) {
        until(|| self.activity.snapshot().active.is_empty()).await;
    }

    pub fn command() -> DirectAdmissionCommand {
        DirectAdmissionCommand {
            workflow_id: WORKFLOW.into(),
            ..DirectAdmissionCommand::default()
        }
    }

    pub async fn admit(&self) -> RetryResult<DirectAdmissionResult> {
        let retry = RetryOptions::keyed("original");
        let command = Self::command();
        let admitted = self.model.admit_retry(&command, retry, self.authority.clone());
        admitted.await.unwrap()
    }

    /// An admitted run that no model was asked to drive.
    pub async fn admit_undriven(&self) -> RetryResult<DirectAdmissionResult> {
        let retry = RetryOptions::keyed("original");
        let command = Self::command();
        let admitted = self.direct.admit_run(&command, retry, self.authority.clone());
        admitted.await.unwrap()
    }

    /// A claim of the owner's for `command` that got no further, as a crash leaves it.
    pub async fn claimed(&self, kind: RetryOperationKind, command: Json) -> RetryRecord {
        let scope = RetryScope {
            workspace_id: self.authority.workspace_id.clone(),
            principal_id: actor().principal_id,
            kind,
        };
        let canonical = canonical_json(&command).unwrap();
        let claims = &self.claims.store;
        let claim = claims.claim(&scope, Some("claimed"), command, &canonical, None);
        claim.await.unwrap().record
    }

    pub async fn runs(&self) -> usize {
        self.stores.events.list_runs().await.unwrap().len()
    }
}

/// What every model of a scene is made of.
struct Parts<'a> {
    orchestrator: &'a Rc<Orchestrator>,
    registered: &'a Rc<RegisteredRetryClaims>,
    requests: &'a Rc<Requests>,
    direct: &'a Rc<DirectAdmissionService>,
    activity: &'a RuntimeActivity,
    execute: &'a ExecuteRun,
    failed: &'a Failed,
}

impl Parts<'_> {
    fn options(&self, checkpoints: Option<Rc<CheckpointAdmissionService>>) -> AdmissionRetryOptions {
        let told = self.failed.clone();
        AdmissionRetryOptions {
            runtime_activity: Some(self.activity.clone()),
            claims: self.registered.clone(),
            requests: self.requests.clone(),
            direct: self.direct.clone(),
            checkpoints,
            orchestrator: self.orchestrator.clone(),
            execute: self.execute.clone(),
            check_resume_authority: None,
            execution_failed: Rc::new(move |run_id, error| {
                told.borrow_mut().push((run_id.to_owned(), error.message().to_owned()));
            }),
        }
    }
}

/// The engine over these stores, and the configuration that its runs are admitted under.
async fn runtime(stores: Stores, effects: Rc<Cell<usize>>) -> (Rc<Orchestrator>, Rc<ConfigurationGenerations>) {
    let text = format!(
        "
id: {WORKFLOW}
name: Admission fence
version: '1'
start: s
nodes:
  s: {{type: start}}
  effect: {{type: 'custom:effect'}}
  gate: {{type: gate, question: Continue?, options: [go]}}
  done: {{type: end}}
edges:
  - {{from: s, to: effect}}
  - {{from: effect, to: gate}}
  - {{from: gate, to: done}}
"
    );
    let executors = builtin_executors();
    executors.register(Rc::new(Effect(effects)));
    engine_for(stores, &text, executors).await
}

/// The same for this one workflow, which is the program and what its items run.
pub async fn engine_for(
    stores: Stores,
    workflow: &str,
    executors: NodeExecutorRegistry,
) -> (Rc<Orchestrator>, Rc<ConfigurationGenerations>) {
    let definition = parse_workflow(workflow, "<inline>").unwrap();
    let id = definition.id.clone();
    let mut workflows = WorkflowRegistry::default();
    workflows.register(definition.clone());
    let executors = Rc::new(executors);
    let orchestrator = Orchestrator::new(OrchestratorOptions {
        admission_execution: Some(Rc::new(Authorized)),
        executors: Some(executors.clone()),
        human_input: Some(Rc::new(PausingHumanInput)),
        ..OrchestratorOptions::new(
            stores,
            Rc::new(AgentRegistry::new(system_clock())),
            Rc::new(workflows),
            Rc::new(TemplateRegistry::default()),
            Rc::new(NoAgents),
        )
    });
    let admission: Weak<Orchestrator> = Rc::downgrade(&orchestrator);
    let admission: Weak<dyn orrery_run::orchestrator::Orchestrator> = admission;
    let options = GenerationOptions {
        store: Rc::new(orchestrator.stores().execution.clone()),
        workflows: orchestrator.stores().workflows.clone(),
        load_assets: Rc::new(move |_| {
            let workflows = vec![definition.clone()];
            Box::pin(async move {
                Ok(GenerationAssets {
                    workflows,
                    ..GenerationAssets::default()
                })
            })
        }),
        admission: Rc::new(admission),
        validate_custom_node: Some(Rc::new(move |node| executors.validate_node(node))),
        node_types: None,
        restore_plugin_executors: None,
    };
    let config = json!({ "program": { "workflow": id, "itemWorkflow": id } });
    let config = parse_orrery_config(&config).unwrap();
    let generations = ConfigurationGenerations::boot(options, &config, "fixture-revision", None);
    let generations = Rc::new(generations.await.unwrap());
    orchestrator.generations.set(Some(generations.clone()));
    (orchestrator, generations)
}
