//! What the admission suites share: retry claims on files, stores that a test can watch, interrupt and
//! answer for, the direct admission service over them, and another process to run it in.
//!
//! [`Engine`] stands in for the two halves of the orchestrator that admission needs, creating a run
//! and attaching it. It does that in the order packages/engine/src/orchestrator.ts has, and the parts
//! are the real ones: definitions and reads, inputs, provenance, workspace, gates, stores, leases and
//! the fence. What it has no part of is the interpreter: a run it attaches does its one effect and
//! ends. It goes when orrery-engine's orchestrator starts and runs.
#![allow(dead_code, reason = "each suite that has this module uses its own part of it")]

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::VecDeque;
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use orrery_admission::admission_execution::{
    AdmissionExecutionPolicy, AdmissionExecutionRuntime, prepare_admission_execution,
};
use orrery_admission::admission_retry::{RegisteredRetryClaims, RetryClaimChecks};
use orrery_admission::configuration_generation::{
    ConfigurationGenerations, GenerationAdmission, GenerationAssets, GenerationOptions,
};
use orrery_admission::configuration_provenance::{configured_generation_secrets, launch_provenance};
use orrery_admission::direct_admission::{DirectAdmissionCaller, DirectAdmissionService};
use orrery_admission::launch::{CapturedLaunch, LaunchCheck, LaunchSelection, Launches, RecordedLaunch};
use orrery_base::{ErrorCode, Json, JsonObject, LocalBoxFuture, OrreryError, Result, Subscription, Work, json};
use orrery_core::config::parse_orrery_config;
use orrery_core::events::is_terminal_status;
use orrery_core::hooks::{HookDecisionValue, HookEventName};
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::{NodeValidation, WorkflowRegistry, parse_workflow, workflow_revision};
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_engine::workspace::{GitWorktreeProvider, GitWorktreeProviderOptions};
use orrery_hooks::lifecycle::{GateRefusalWords, gate_refusal};
use orrery_js::json::{from_value, stringify, to_value};
use orrery_js::regexp;
use orrery_model::admission_retry::{
    FreshValidation, RetryAuthority, RetryClaim, RetryClaimFinder, RetryClaimStore, RetryFaults, RetryLimits,
    RetryOptions, RetryPhase, RetryRecord, RetryScope, RetryTombstones,
};
use orrery_model::submission::{
    DirectAdmissionAuthority, DirectAdmissionCommand, GitRefAllowance, RunAdmissionVerifier,
};
use orrery_model::workflow_inputs::validate_workflow_inputs;
use orrery_model::*;
use orrery_run::execution_inputs::{AlsoProtect, protect_execution_inputs};
use orrery_run::generation::{GenerationMaterial, WorkflowIdentity};
use orrery_run::model::AgentRegistry;
use orrery_run::orchestrator::{
    Orchestrator as _, OrchestratorControl as _, SessionFactory, SessionOrigin, StartRunOptions, ValidatedStart,
    run_lease_resource,
};
use orrery_run::run_context::{RunContext, RunContextDeps, WorkItemProjectionSink};
use orrery_run::workspace::{
    ProvisionInput, WorkspaceProvider, git_object_pattern, git_ref_allowance_valid, git_ref_moved, git_ref_refusal,
};
use orrery_store::{
    EventFilter, EventJournal, EventListener, EventObservations, EventRange, EventStore, EventSync, ExecutionInputs,
    ExecutionObserver, ExecutionPayloadReference, ExecutionSensitivity, ExecutionStore, FileRetryClaimStore,
    InMemoryEventStore, JsonlEventStore, LeaseRequest, ProtectedEventStore, RetryClaimStoreOptions, RetrySnapshots,
    Stores, WorkflowVersionStore, file_stores, memory_stores, owns_lease,
};
use orrery_testkit::TempWorkspace;

// ---------------------------------------------------------------- refusals and checks

/// What a suite's claims are refused with.
#[derive(Clone, Copy)]
pub enum Faults {
    /// `RUN_STATE`, with the reason beside it.
    RunState,
    /// `RETRY_CONFLICT` and `RETRY_LIMIT`.
    Retry,
}

impl RetryFaults for Faults {
    fn conflict(&self) -> OrreryError {
        match self {
            Faults::RunState => run_state("conflict").with_details(json!({ "retryReason": "conflict" })),
            Faults::Retry => OrreryError::new(ErrorCode::RetryConflict, "Conflict"),
        }
    }

    fn limit(&self) -> OrreryError {
        match self {
            Faults::RunState => run_state("quota").with_details(json!({ "retryReason": "limit" })),
            Faults::Retry => OrreryError::new(ErrorCode::RetryLimit, "Limit"),
        }
    }
}

pub fn run_state(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::RunState, message)
}

#[track_caller]
pub fn refused<T: std::fmt::Debug>(answer: Result<T>, code: ErrorCode) -> OrreryError {
    let error = answer.expect_err("a refusal");
    assert_eq!(*error.code(), code, "{error:?}");
    error
}

/// `retryReason` of a refusal's details.
pub fn retry_reason(error: &OrreryError) -> Option<&str> {
    error.detail("retryReason")?.as_str()
}

/// A result with `replayed: true`, as the wire has it.
pub fn replayed(first: &Json) -> Json {
    let mut again = first.clone();
    assert_eq!(first["state"], "resolved", "{first}");
    again["replayed"] = Json::Bool(true);
    again
}

pub fn text<'a>(value: &'a Json, pointer: &str) -> &'a str {
    let found = value.pointer(pointer).and_then(Json::as_str);
    found.unwrap_or_else(|| panic!("no text at {pointer} in {value}"))
}

/// An authority's check: `vi.fn(async () => {})`. It allows until it is told to refuse.
#[derive(Default)]
pub struct Check {
    seen: RefCell<Vec<Json>>,
    /// What the next calls answer. After them, `refusal`.
    next: RefCell<VecDeque<Option<OrreryError>>>,
    refusal: RefCell<Option<OrreryError>>,
    ask: RefCell<Option<Rc<dyn Fn(&Json) -> Result<()>>>>,
}

impl Check {
    pub fn calls(&self) -> usize {
        self.seen.borrow().len()
    }

    pub fn seen(&self) -> Vec<Json> {
        self.seen.borrow().clone()
    }

    pub fn allow_once(&self) {
        self.next.borrow_mut().push_back(None);
    }

    pub fn refuse_once(&self, error: OrreryError) {
        self.next.borrow_mut().push_back(Some(error));
    }

    pub fn refuse(&self, error: OrreryError) {
        self.refusal.replace(Some(error));
    }

    pub fn allow(&self) {
        self.refusal.take();
    }

    pub fn answer(&self, ask: impl Fn(&Json) -> Result<()> + 'static) {
        self.ask.replace(Some(Rc::new(ask)));
    }

    pub fn ask(&self, about: Json) -> Result<()> {
        self.seen.borrow_mut().push(about.clone());
        let next = self.next.borrow_mut().pop_front();
        let refusal = next.unwrap_or_else(|| self.refusal.borrow().clone());
        refusal.map_or(Ok(()), Err)?;
        let ask = self.ask.borrow().clone();
        ask.map_or(Ok(()), |ask| ask(&about))
    }
}

/// Who calls the claims themselves.
pub struct Caller {
    principal: &'static str,
    workspace: &'static str,
    pub check: Rc<Check>,
}

impl Caller {
    pub fn new(principal: &'static str, workspace: &'static str) -> Rc<Self> {
        Rc::new(Caller {
            principal,
            workspace,
            check: Rc::default(),
        })
    }

    pub fn alice() -> Rc<Self> {
        Self::new("alice", "workspace")
    }

    /// Alice, who is always refused with `error`.
    pub fn refused(error: OrreryError) -> Rc<Self> {
        let caller = Self::alice();
        caller.check.refuse(error);
        caller
    }
}

#[async_trait(?Send)]
impl RetryAuthority for Caller {
    fn principal_id(&self) -> &str {
        self.principal
    }
    fn workspace_id(&self) -> &str {
        self.workspace
    }
    async fn authorize(&self, command: &Json) -> Result<()> {
        self.check.ask(command.clone())
    }
}

/// What an operation registers beside itself: `authorizeClaim` and `verifyAccepted`.
#[derive(Clone, Default)]
pub struct Checks {
    pub authorize: Rc<Check>,
    pub verify: Rc<Check>,
}

#[async_trait(?Send)]
impl RetryClaimChecks for Checks {
    async fn authorize_claim(&self, command: Json, _: Option<JsonObject>, _: bool) -> Result<()> {
        self.authorize.ask(command)
    }

    async fn verify_accepted(&self, command: Json, _: Option<JsonObject>, _: Json, _: &str) -> Result<()> {
        self.verify.ask(command)
    }
}

// ---------------------------------------------------------------- watched stores

/// A call that a test can see, hold or fail.
#[derive(Clone, Debug, PartialEq)]
pub enum Call {
    Append(OrreryEventType),
    Synchronize(OrreryEventType),
    GetGeneration(String),
    PutGeneration(String),
    PutInputs { run_id: String, workflow_id: String },
    PutPayload,
    Claim,
    ReadClaim,
    LockClaim,
    WriteClaim(RetryPhase),
    Capture,
    RestoreLaunch,
    ValidateLaunch,
    StartRun,
    Run,
    CheckRef,
    OnRunAdmitted,
}

impl Call {
    /// Whether it changes what is stored of a run or an admission. Generations are apart: the claims
    /// keep their own there.
    pub fn mutates(&self) -> bool {
        matches!(
            self,
            Call::Append(_)
                | Call::PutInputs { .. }
                | Call::PutPayload
                | Call::OnRunAdmitted
                | Call::StartRun
                | Call::Run
        )
    }

    pub fn writes_generation(&self) -> bool {
        matches!(self, Call::PutGeneration(_))
    }
}

pub type Hook = Rc<dyn Fn(&Call) -> LocalBoxFuture<'static, Result<()>>>;

pub type Claimed = Rc<dyn Fn(&RetryClaim) -> LocalBoxFuture<'static, ()>>;

/// What the watched parts of one test go through.
#[derive(Default)]
pub struct Tap {
    calls: RefCell<Vec<Call>>,
    before: RefCell<Option<Hook>>,
    after: RefCell<Option<Hook>>,
    /// What a read of a generation answers instead of what is stored.
    pub read_generation: RefCell<Option<Rc<dyn Fn(&str, Option<Json>) -> Option<Json>>>>,
    /// What is stored instead of a generation. `None`: nothing.
    pub write_generation: RefCell<Option<Rc<dyn Fn(&str, Json) -> Option<Json>>>>,
    pub read_inputs: RefCell<Option<Rc<dyn Fn(ExecutionInputs) -> ExecutionInputs>>>,
    pub read_claim: RefCell<Option<Rc<dyn Fn(Option<RetryRecord>) -> Option<RetryRecord>>>>,
    /// Waited for after a claim, before its caller has it.
    pub claimed: RefCell<Option<Claimed>>,
    /// Whose locks claims are locked with, instead of the store's own.
    lock_through: RefCell<Option<Rc<FileRetryClaimStore>>>,
    /// The workflow store has no definition.
    pub hide_definitions: Cell<bool>,
    /// The event store cannot synchronize an exact event.
    pub no_sync: Cell<bool>,
}

impl Tap {
    pub fn calls(&self) -> Vec<Call> {
        self.calls.borrow().clone()
    }

    pub fn count(&self, matches: impl Fn(&Call) -> bool) -> usize {
        self.calls.borrow().iter().filter(|call| matches(call)).count()
    }

    pub fn times(&self, call: &Call) -> usize {
        self.count(|made| made == call)
    }

    /// Forget the calls so far.
    pub fn clear(&self) {
        self.calls.borrow_mut().clear();
    }

    /// `vi.restoreAllMocks()`: what is watched answers for itself again.
    pub fn restore(&self) {
        self.before.take();
        self.after.take();
        self.read_generation.take();
        self.write_generation.take();
        self.read_inputs.take();
        self.read_claim.take();
        self.claimed.take();
        self.lock_through.take();
        self.hide_definitions.set(false);
        self.no_sync.set(false);
    }

    pub fn before(&self, hook: Hook) {
        self.before.replace(Some(hook));
    }

    pub fn after(&self, hook: Hook) {
        self.after.replace(Some(hook));
    }

    async fn around<T>(&self, call: Call, work: impl Future<Output = Result<T>>) -> Result<T> {
        self.calls.borrow_mut().push(call.clone());
        Self::ask(&self.before, &call).await?;
        let answer = work.await?;
        Self::ask(&self.after, &call).await?;
        Ok(answer)
    }

    async fn ask(hook: &RefCell<Option<Hook>>, call: &Call) -> Result<()> {
        let hook = hook.borrow().clone();
        match hook {
            Some(hook) => hook(call).await,
            None => Ok(()),
        }
    }
}

/// A hook that only looks, and answers at once.
pub fn hook(look: impl Fn(&Call) -> Result<()> + 'static) -> Hook {
    Rc::new(move |call| {
        let answer = look(call);
        Box::pin(async move { answer })
    })
}

/// Fails every call that `matches`.
pub fn failing(matches: impl Fn(&Call) -> bool + 'static, message: &'static str) -> Hook {
    hook(move |call| match matches(call) {
        true => Err(OrreryError::plain(message)),
        false => Ok(()),
    })
}

/// Fails the first call that `matches`.
pub fn failing_once(matches: impl Fn(&Call) -> bool + 'static, message: &'static str) -> Hook {
    let failed = Cell::new(false);
    hook(move |call| match !failed.get() && matches(call) {
        true => {
            failed.set(true);
            Err(OrreryError::plain(message))
        }
        false => Ok(()),
    })
}

/// A store, a provider or a launch that is watched.
pub struct Watched<T: ?Sized> {
    inner: Rc<T>,
    tap: Rc<Tap>,
}

impl<T: ?Sized> Watched<T> {
    fn new(inner: Rc<T>, tap: &Rc<Tap>) -> Rc<Self> {
        Rc::new(Watched {
            inner,
            tap: tap.clone(),
        })
    }
}

#[async_trait(?Send)]
impl EventStore for Watched<dyn EventStore> {
    fn protects(&self) -> bool {
        self.inner.protects()
    }
    fn observations(&self) -> Option<&dyn EventObservations> {
        self.inner.observations()
    }
    fn event_sync(&self) -> Option<&dyn EventSync> {
        (!self.tap.no_sync.get()).then_some(self)
    }
    fn journal(&self) -> Option<&dyn EventJournal> {
        self.inner.journal()
    }
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        let call = Call::Append(input.event_type());
        self.tap.around(call, self.inner.append(input)).await
    }
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.inner.read(run_id).await
    }
    async fn read_types(&self, run_id: &str, types: &[OrreryEventType]) -> Result<Vec<OrreryEvent>> {
        self.inner.read_types(run_id, types).await
    }
    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
        self.inner.read_range(run_id, range).await
    }
    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        self.inner.last_seq(run_id).await
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        self.inner.list_runs().await
    }
    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.inner.subscribe(listener, filter)
    }
}

#[async_trait(?Send)]
impl EventSync for Watched<dyn EventStore> {
    async fn synchronize_event(&self, expected: &OrreryEvent) -> Result<OrreryEvent> {
        let sync = self.inner.event_sync().expect("a store that synchronizes");
        let call = Call::Synchronize(expected.event_type());
        self.tap.around(call, sync.synchronize_event(expected)).await
    }
}

#[async_trait(?Send)]
impl ExecutionStore for Watched<dyn ExecutionStore> {
    fn observer(&self) -> Option<&dyn ExecutionObserver> {
        self.inner.observer()
    }
    fn retry_snapshots(&self) -> Option<&dyn RetrySnapshots> {
        self.inner.retry_snapshots()
    }
    async fn get_generation(&self, id: &str) -> Result<Option<Json>> {
        let call = Call::GetGeneration(id.to_owned());
        let stored = self.tap.around(call, self.inner.get_generation(id)).await?;
        let read = self.tap.read_generation.borrow().clone();
        Ok(match read {
            Some(read) => read(id, stored),
            None => stored,
        })
    }
    async fn put_generation(&self, id: &str, snapshot: Json) -> Result<()> {
        let write = self.tap.write_generation.borrow().clone();
        let snapshot = match write {
            Some(write) => write(id, snapshot),
            None => Some(snapshot),
        };
        let Some(snapshot) = snapshot else { return Ok(()) };
        let call = Call::PutGeneration(id.to_owned());
        self.tap.around(call, self.inner.put_generation(id, snapshot)).await
    }
    async fn get_inputs(&self, run_id: &str) -> Result<Option<ExecutionInputs>> {
        let stored = self.inner.get_inputs(run_id).await?;
        let read = self.tap.read_inputs.borrow().clone();
        Ok(match read {
            Some(read) => stored.map(|inputs| read(inputs)),
            None => stored,
        })
    }
    async fn put_inputs(&self, inputs: ExecutionInputs) -> Result<()> {
        let call = Call::PutInputs {
            run_id: inputs.run_id.clone(),
            workflow_id: inputs.workflow_id.clone(),
        };
        self.tap.around(call, self.inner.put_inputs(inputs)).await
    }
    async fn add_sensitivity(&self, run_id: &str, sensitivity: ExecutionSensitivity) -> Result<()> {
        self.inner.add_sensitivity(run_id, sensitivity).await
    }
    async fn get_payload(&self, run_id: &str, r#ref: &str, r#type: &str) -> Result<Json> {
        self.inner.get_payload(run_id, r#ref, r#type).await
    }
    async fn get_payloads(&self, references: Vec<ExecutionPayloadReference>) -> Result<Vec<Json>> {
        self.inner.get_payloads(references).await
    }
    async fn put_payload(&self, r#ref: &str, input: OrreryEventInput) -> Result<()> {
        self.tap
            .around(Call::PutPayload, self.inner.put_payload(r#ref, input))
            .await
    }
}

#[async_trait(?Send)]
impl WorkflowVersionStore for Watched<dyn WorkflowVersionStore> {
    async fn get(&self, id: &str, version: &str) -> Result<Option<WorkflowDefinition>> {
        if self.tap.hide_definitions.get() {
            return Ok(None);
        }
        self.inner.get(id, version).await
    }
    async fn put(&self, def: &WorkflowDefinition) -> Result<bool> {
        self.inner.put(def).await
    }
    async fn versions(&self, id: &str) -> Result<Vec<String>> {
        self.inner.versions(id).await
    }
}

#[async_trait(?Send)]
impl RetryClaimStore for Watched<FileRetryClaimStore> {
    async fn claim(
        &self,
        scope: &RetryScope,
        key: Option<&str>,
        command: Json,
        canonical: &str,
        validate_fresh: Option<FreshValidation<'_>>,
    ) -> Result<RetryClaim> {
        let claimed = self.inner.claim(scope, key, command, canonical, validate_fresh);
        let claimed = self.tap.around(Call::Claim, claimed).await?;
        let wait = self.tap.claimed.borrow().clone();
        if let Some(wait) = wait {
            wait(&claimed).await;
        }
        Ok(claimed)
    }
    async fn read(&self, operation_id: &str) -> Result<Option<RetryRecord>> {
        let stored = self.tap.around(Call::ReadClaim, self.inner.read(operation_id)).await?;
        let read = self.tap.read_claim.borrow().clone();
        Ok(match read {
            Some(read) => read(stored),
            None => stored,
        })
    }
    async fn lock(&self, operation_id: &str, action: Work<'_>) -> Result<()> {
        let locked = async {
            let through = self.tap.lock_through.borrow().clone();
            let store = through.as_ref().unwrap_or(&self.inner);
            store.lock(operation_id, action).await
        };
        self.tap.around(Call::LockClaim, locked).await
    }
    async fn write(&self, record: &RetryRecord) -> Result<()> {
        let call = Call::WriteClaim(record.phase);
        self.tap.around(call, self.inner.write(record)).await
    }
    async fn batch(&self) -> Result<Vec<String>> {
        self.inner.batch().await
    }
    fn finder(&self) -> Option<&dyn RetryClaimFinder> {
        self.inner.finder()
    }
    fn tombstones(&self) -> Option<&dyn RetryTombstones> {
        self.inner.tombstones()
    }
}

#[async_trait(?Send)]
impl WorkspaceProvider for Watched<dyn WorkspaceProvider> {
    fn name(&self) -> &str {
        self.inner.name()
    }
    async fn provision(&self, input: ProvisionInput) -> Result<Workspace> {
        self.inner.provision(input).await
    }
    async fn check_ref(&self, git_ref: &str, allowed: Option<&GitRefAllowance>) -> Option<Result<String>> {
        let checked = self.inner.check_ref(git_ref, allowed).await?;
        Some(self.tap.around(Call::CheckRef, async { checked }).await)
    }
    async fn validate(&self, workspace: &Workspace) -> Result<()> {
        self.inner.validate(workspace).await
    }
}

/// `stores` with everything admission writes watched, and events protected through what is watched.
fn watch(stores: Stores, public_events: Rc<dyn EventStore>, tap: &Rc<Tap>) -> Stores {
    let execution = Watched::new(stores.execution.clone(), tap);
    let workflows = Watched::new(stores.workflows.clone(), tap);
    let events: Rc<dyn EventStore> = Rc::new(ProtectedEventStore::new(
        public_events,
        execution.clone(),
        Some(workflows.clone()),
    ));
    Stores {
        events: Watched::new(events, tap),
        execution,
        workflows,
        ..stores
    }
}

/// The stores in `dir`, as a process that opens it has them.
pub fn stores_in(dir: &str, tap: &Rc<Tap>) -> Stores {
    let events = JsonlEventStore::new(dir, orrery_base::system_clock(), None);
    watch(file_stores(dir, None, None).expect("stores"), Rc::new(events), tap)
}

fn stores_in_memory(tap: &Rc<Tap>) -> Stores {
    let events = InMemoryEventStore::new(orrery_base::system_clock());
    watch(memory_stores(None), Rc::new(events), tap)
}

// ---------------------------------------------------------------- claims

pub struct ClaimOptions {
    pub faults: Faults,
    pub max_claims_per_principal: Option<i64>,
    /// `None`: the store's own, 100 ms.
    pub lock_timeout_ms: Option<i64>,
}

/// The claims in one directory, as one process has them.
#[derive(Clone)]
pub struct Claims {
    pub tap: Rc<Tap>,
    pub store: Rc<Watched<FileRetryClaimStore>>,
    pub claims: Rc<RegisteredRetryClaims>,
}

impl std::ops::Deref for Claims {
    type Target = RegisteredRetryClaims;
    fn deref(&self) -> &RegisteredRetryClaims {
        &self.claims
    }
}

impl Claims {
    /// Over a directory and an execution store of its own.
    pub fn open(dir: &TempWorkspace, options: ClaimOptions) -> Self {
        Self::in_directory(&path_of(dir), options)
    }

    pub fn in_directory(dir: &str, options: ClaimOptions) -> Self {
        let tap = Rc::<Tap>::default();
        let execution: Rc<dyn ExecutionStore> = Rc::new(orrery_store::FileExecutionStore::new(dir));
        Self::over(dir, Watched::new(execution, &tap), &tap, options)
    }

    pub fn over(dir: &str, execution: Rc<dyn ExecutionStore>, tap: &Rc<Tap>, options: ClaimOptions) -> Self {
        let store = FileRetryClaimStore::new(RetryClaimStoreOptions {
            store_dir: dir.to_owned(),
            execution,
            faults: Rc::new(options.faults),
            limits: options.max_claims_per_principal.map(|limit| RetryLimits {
                max_claims_per_principal: limit,
                ..orrery_store::DEFAULT_RETRY_LIMITS
            }),
            lock_timeout_ms: options.lock_timeout_ms,
        });
        let store = Watched::new(Rc::new(store.expect("a claim store")), tap);
        Claims {
            tap: tap.clone(),
            claims: Rc::new(RegisteredRetryClaims::new(store.clone(), Rc::new(options.faults))),
            store,
        }
    }

    /// From here on claims are locked as `other` does it: with its patience.
    pub fn lock_through(&self, other: &Claims) {
        let other = other.store.inner.clone();
        self.tap.lock_through.replace(Some(other));
    }

    pub async fn batch(&self) -> Vec<String> {
        self.store.batch().await.expect("a batch")
    }

    pub async fn record(&self, operation_id: &str) -> RetryRecord {
        let found = self.store.read(operation_id).await.expect("a readable claim");
        found.expect("a claim")
    }
}

pub fn path_of(dir: &TempWorkspace) -> String {
    dir.path().to_str().expect("a path in UTF-8").to_owned()
}

/// The names in the claims' journal.
pub fn journal(dir: &TempWorkspace) -> Vec<String> {
    dir.list("admission-retries")
}

/// Replace an accepted claim by its tombstone, as the housekeeping that compacts one does: name it in
/// the catalog, and let the next use of the catalog finish.
pub async fn compact(dir: &TempWorkspace, claims: &Claims, operation_id: &str) {
    let read = |name: &str| orrery_js::json::parse(&dir.read(&format!("admission-retries/{name}"))).expect("JSON");
    let mut catalog = read("catalog.json");
    catalog["compacting"] = read(&format!("{operation_id}.json"));
    dir.write("admission-retries/catalog.json", &stringify(&catalog));
    claims.batch().await;
    let tombstones = claims.store.tombstones().expect("a store that compacts");
    let tombstone = tombstones.tombstone(operation_id).await.expect("a readable tombstone");
    assert!(tombstone.is_some(), "the claim was compacted");
}

// ---------------------------------------------------------------- launches

/// The launches of the configuration, watched. It keeps the options of every start.
pub struct WatchedLaunches {
    generations: Rc<ConfigurationGenerations>,
    tap: Rc<Tap>,
    starts: Rc<RefCell<Vec<StartRunOptions>>>,
    /// The next launch does not take a reserved run id.
    pub unsupported_once: Cell<bool>,
}

struct WatchedLaunch {
    inner: Rc<dyn CapturedLaunch>,
    tap: Rc<Tap>,
    starts: Rc<RefCell<Vec<StartRunOptions>>>,
    takes_reserved_run_ids: bool,
}

impl WatchedLaunches {
    pub fn starts(&self) -> Vec<StartRunOptions> {
        self.starts.borrow().clone()
    }

    async fn launch(
        &self,
        call: Call,
        launch: impl Future<Output = Result<Rc<dyn CapturedLaunch>>>,
    ) -> Result<Rc<dyn CapturedLaunch>> {
        Ok(Rc::new(WatchedLaunch {
            inner: self.tap.around(call, launch).await?,
            tap: self.tap.clone(),
            starts: self.starts.clone(),
            takes_reserved_run_ids: !self.unsupported_once.take(),
        }))
    }
}

#[async_trait(?Send)]
impl Launches for WatchedLaunches {
    async fn capture_launch(&self, selection: LaunchSelection) -> Result<Rc<dyn CapturedLaunch>> {
        self.launch(Call::Capture, self.generations.capture_launch(selection))
            .await
    }
    async fn restore_launch(&self, recorded: RecordedLaunch, request_id: &str) -> Result<Rc<dyn CapturedLaunch>> {
        let launch = self.generations.restore_launch(recorded, request_id);
        self.launch(Call::RestoreLaunch, launch).await
    }
    async fn restore_direct_launch(&self, recorded: RecordedLaunch) -> Result<Rc<dyn CapturedLaunch>> {
        let launch = self.generations.restore_direct_launch(recorded);
        self.launch(Call::RestoreLaunch, launch).await
    }
}

#[async_trait(?Send)]
impl CapturedLaunch for WatchedLaunch {
    fn generation_id(&self) -> &str {
        self.inner.generation_id()
    }
    fn workflow(&self) -> &WorkflowIdentity {
        self.inner.workflow()
    }
    fn takes_reserved_run_ids(&self) -> bool {
        self.takes_reserved_run_ids
    }
    async fn validate_start_run(&self, options: StartRunOptions) -> Result<LaunchCheck> {
        let checked = self.inner.validate_start_run(options);
        self.tap.around(Call::ValidateLaunch, checked).await
    }
    async fn start_run(&self, options: StartRunOptions) -> Result<String> {
        self.starts.borrow_mut().push(options.clone());
        self.tap.around(Call::StartRun, self.inner.start_run(options)).await
    }
}

// ---------------------------------------------------------------- the orchestrator's part

struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(
        &self,
        _: orrery_run::model::OpenSessionOptions,
        _: Option<SessionOrigin>,
    ) -> Result<Rc<dyn orrery_run::model::AgentSession>> {
        Err(OrreryError::plain("these suites open no agent"))
    }
}

struct NoWorkItems;

#[async_trait(?Send)]
impl WorkItemProjectionSink for NoWorkItems {
    async fn project(&self, _: &Stores, _: &RunState, _: &str, _: &str) -> Result<()> {
        Ok(())
    }
}

/// Whoever may attach an admitted run now: `admissionExecution.authorize`.
pub type AuthorizeExecution = Rc<dyn Fn(AdmissionExecutionPolicy) -> LocalBoxFuture<'static, Result<()>>>;

struct Authorized(AuthorizeExecution);

#[async_trait(?Send)]
impl AdmissionExecutionRuntime for Authorized {
    async fn authorize(&self, policy: &AdmissionExecutionPolicy) -> Result<()> {
        (self.0)(policy.clone()).await
    }
}

pub type Effect = Rc<dyn Fn() -> LocalBoxFuture<'static, ()>>;

pub struct Engine {
    pub tap: Rc<Tap>,
    /// The real one, for what of it is there.
    pub orchestrator: Rc<Orchestrator>,
    generations: OnceCell<Rc<ConfigurationGenerations>>,
    pub admission_execution: RefCell<Option<AuthorizeExecution>>,
    /// What the run's one step does.
    pub effect: RefCell<Option<Effect>>,
    effects: Cell<usize>,
}

/// The generations hold the engine, which holds them.
struct Admission(Weak<Engine>);

#[async_trait(?Send)]
impl GenerationAdmission for Admission {
    async fn validate_start_run(
        &self,
        options: StartRunOptions,
        generation: Rc<GenerationMaterial>,
    ) -> Result<LaunchCheck> {
        let engine = self.0.upgrade().expect("the engine");
        let checked = engine.validate_start_run(&options, generation).await?;
        Ok(LaunchCheck {
            git_ref_object: checked.git_ref_object,
        })
    }

    async fn start_run(&self, options: StartRunOptions, generation: Rc<GenerationMaterial>) -> Result<String> {
        let engine = self.0.upgrade().expect("the engine");
        engine.start_run(options, generation).await
    }
}

impl Engine {
    /// An engine whose current configuration has `definition` as its only workflow.
    pub async fn new(
        stores: Stores,
        tap: &Rc<Tap>,
        definition: WorkflowDefinition,
        workspace_provider: Option<Rc<dyn WorkspaceProvider>>,
    ) -> Rc<Self> {
        let clock = orrery_base::system_clock();
        let mut registry = WorkflowRegistry::default();
        registry.register(definition.clone());
        let mut options = OrchestratorOptions::new(
            stores,
            Rc::new(AgentRegistry::new(clock)),
            Rc::new(registry),
            Rc::new(TemplateRegistry::default()),
            Rc::new(NoAgents),
        );
        options.workspace_provider = workspace_provider.map(|provider| Watched::new(provider, tap) as _);
        let engine = Rc::new(Engine {
            tap: tap.clone(),
            orchestrator: Orchestrator::new(options),
            generations: OnceCell::new(),
            admission_execution: RefCell::new(Some(Rc::new(|_| Box::pin(async { Ok(()) })))),
            effect: RefCell::default(),
            effects: Cell::default(),
        });
        let stores = engine.stores();
        let program = json!({ "agents": [], "program": { "workflow": definition.id, "itemWorkflow": definition.id } });
        let options = GenerationOptions {
            store: Rc::new(stores.execution.clone()),
            workflows: stores.workflows.clone(),
            load_assets: Rc::new(move |_| {
                let workflows = vec![definition.clone()];
                Box::pin(async move {
                    Ok(GenerationAssets {
                        workflows,
                        ..GenerationAssets::default()
                    })
                })
            }),
            admission: Rc::new(Admission(Rc::downgrade(&engine))),
            validate_custom_node: Some(Rc::new(|_| Some(NodeValidation::default()))),
            node_types: None,
            restore_plugin_executors: None,
        };
        let config = parse_orrery_config(&program).expect("a configuration");
        let generations = ConfigurationGenerations::boot(options, &config, "fixture", None).await;
        let generations = Rc::new(generations.expect("the first generation"));
        engine.orchestrator.generations.set(Some(generations.clone()));
        assert!(engine.generations.set(generations).is_ok());
        engine
    }

    pub fn stores(&self) -> &Rc<Stores> {
        self.orchestrator.stores()
    }

    pub fn generations(&self) -> &Rc<ConfigurationGenerations> {
        self.generations.get().expect("the generations")
    }

    /// How many times the run's step was done.
    pub fn effects(&self) -> usize {
        self.effects.get()
    }

    pub async fn state(&self, run_id: &str) -> Run {
        self.orchestrator.get_state(run_id).await.expect("a run").run
    }

    pub async fn events(&self, run_id: &str) -> Vec<OrreryEvent> {
        self.stores().events.read(run_id).await.expect("a log")
    }

    pub async fn runs(&self) -> Vec<String> {
        self.stores().events.list_runs().await.expect("the runs")
    }

    pub async fn generation_record(&self, id: &str) -> Option<Json> {
        let read = self.stores().execution.get_generation(id).await;
        read.expect("a readable record")
    }

    /// `validateStartRun`, for what an admission can ask for.
    pub async fn validate_start_run(
        &self,
        options: &StartRunOptions,
        generation: Rc<GenerationMaterial>,
    ) -> Result<ValidatedStart> {
        let id = options.workflow_id.as_deref().expect("a workflow");
        let version = options.workflow_version.as_deref();
        let workflows = Some(generation.workflows.clone());
        let definition = self.orchestrator.select_definition(id, version, workflows).await?;
        if let Some(expected) = &options.expected_workflow_revision
            && *expected != workflow_revision(&definition)
        {
            let message =
                format!("workflow '{id}' changed since its inputs were validated; validate them again before starting");
            return Err(OrreryError::new(ErrorCode::WorkflowInvalid, message));
        }
        let supplied = options.vars.clone().unwrap_or_default();
        let inputs = validate_workflow_inputs(&definition.vars, definition.input_schema.as_ref(), &supplied);
        if !inputs.validation.ok {
            let errors = &inputs.validation.errors;
            let listed: Vec<String> = errors.iter().map(|e| format!("{}: {}", e.path, e.message)).collect();
            let message = format!("workflow '{id}' inputs are invalid: {}", listed.join("; "));
            return Err(OrreryError::new(ErrorCode::WorkflowInputInvalid, message));
        }
        let git_ref_object = self.check_git_ref(options).await?;
        Ok(ValidatedStart {
            definition,
            vars: inputs.vars,
            generation: Some(generation),
            git_ref_object,
        })
    }

    async fn check_git_ref(&self, options: &StartRunOptions) -> Result<Option<String>> {
        let pin = options.git_ref_object.as_ref();
        if pin.is_some_and(|pin| options.git_ref.is_none() || !git_object_pattern().test(pin)) {
            return Err(run_state("a pinned git ref object needs its ref"));
        }
        let allowed = options.allowed_git_ref.as_ref();
        if allowed.is_some_and(|allowed| {
            !git_ref_allowance_valid(allowed)
                || Some(&allowed.git_ref) != options.git_ref.as_ref()
                || pin.is_some_and(|pin| *pin != allowed.object)
        }) {
            return Err(run_state(
                "a git ref allowance covers only the run's own ref and the object it names",
            ));
        }
        let Some(git_ref) = &options.git_ref else {
            return Ok(None);
        };
        if options.workspace.is_some() || options.work_item_id.is_some() || options.request_id.is_some() {
            let why = "only a root run with a workspace of its own takes a ref";
            return Err(git_ref_refusal(git_ref, why));
        }
        let provider = self.orchestrator.workspace_provider.get();
        let Some(object) = provider.check_ref(git_ref, allowed).await else {
            let name = provider.name();
            let why = format!("the '{name}' workspace does not give runs a checkout of a ref");
            return Err(git_ref_refusal(git_ref, &why));
        };
        let object = object?;
        if pin.is_some_and(|pin| *pin != object) {
            let why = "it moved after the run was admitted; admit the run again";
            return Err(git_ref_moved(git_ref, why));
        }
        Ok(Some(object))
    }

    /// `startRun`, for what an admission can ask for.
    pub async fn start_run(&self, options: StartRunOptions, generation: Rc<GenerationMaterial>) -> Result<String> {
        let stores = self.stores();
        if let Some(id) = &options.request_id
            && stores.requests.get(id).await?.is_none()
        {
            return Err(run_state("associated Request is unavailable"));
        }
        let ValidatedStart {
            definition,
            vars,
            git_ref_object,
            ..
        } = self.validate_start_run(&options, generation.clone()).await?;
        let supplied = options.vars.clone().unwrap_or_default();
        let provenance = launch_provenance(&generation, &definition, &vars, &supplied, None, false)?;
        self.generations().restore(&generation.snapshot.id).await?;
        let reserved = options.admission_run_id.as_ref();
        if reserved.is_some_and(|id| {
            !regexp!("^run_[a-f0-9-]{36}$").test(id)
                || options.actor.is_none()
                || options.direct_admission_id.is_some() == options.request_admission_id.is_some()
        }) {
            return Err(run_state("Invalid reserved admission identity"));
        }
        let new_id = || new_id_at(IdPrefix::Run, orrery_base::system_clock().now().unsigned_abs());
        let run_id = reserved.cloned().unwrap_or_else(new_id);
        if reserved.is_some()
            && (stores.events.last_seq(&run_id).await?.is_some()
                || stores.execution.get_inputs(&run_id).await?.is_some())
        {
            return Err(run_state(
                "Reserved admission was already prepared; reconcile its original receipt",
            ));
        }
        self.run_admit_gate(&run_id).await?;
        stores.workflows.put(&definition).await?;
        let vars: indexmap::IndexMap<String, Json> = vars.into_iter().collect();
        let also = AlsoProtect {
            names: options.sensitive_vars.as_deref().unwrap_or_default(),
            values: options.protected_values.as_deref().unwrap_or_default(),
        };
        let inputs = protect_execution_inputs(&run_id, &definition, &vars, None, also)?;
        let (id, version) = (definition.id.clone(), definition.version.clone());
        let plain = || {
            ExecutionInputs::new(
                vec![],
                vec![],
                run_id.clone(),
                id.clone(),
                version.clone(),
                vars.clone(),
            )
        };
        let mut inputs = inputs.unwrap_or_else(plain);
        let configured = configured_generation_secrets(&generation).into_iter();
        inputs.secrets.extend(configured.map(Json::String));
        stores.execution.put_inputs(inputs).await?;
        let workspace = match &options.workspace {
            Some(workspace) => workspace.clone(),
            None => {
                let input = ProvisionInput {
                    run_id: run_id.clone(),
                    workflow_id: id.clone(),
                    git_ref: options.git_ref.clone(),
                    git_ref_object: git_ref_object.clone(),
                    allowed_git_ref: options.allowed_git_ref.clone(),
                    ..ProvisionInput::default()
                };
                self.orchestrator.workspace_provider.get().provision(input).await?
            }
        };
        if let Some(git_ref) = &options.git_ref {
            let own = workspace.root_provisioning.as_ref();
            if own.and_then(|own| own.r#ref.as_ref()) != Some(git_ref)
                || own.and_then(|own| own.ref_object.as_ref()) != git_ref_object.as_ref()
            {
                let why = "the workspace provider did not check it out";
                return Err(git_ref_refusal(git_ref, why));
            }
        }
        let created = RunCreated {
            actor: options.actor,
            provenance: Some(provenance),
            workflow_stored: true,
            execution_inputs_stored: true,
            request_id: options.request_id,
            request_admission_id: options.request_admission_id,
            direct_admission_id: options.direct_admission_id,
            work_item_id: options.work_item_id,
            origin: options.origin,
            coordinator: options.coordinator,
            collaboration: options.collaboration,
            ..RunCreated::new(id, version, workspace, vars)
        };
        let created: orrery_run::model::EventDraft = created.into();
        stores.events.append(created.for_run(run_id.clone())).await?;
        Ok(run_id)
    }

    /// `runAdmitGate`
    async fn run_admit_gate(&self, run_id: &str) -> Result<()> {
        let Some(gates) = self.orchestrator.lifecycle_gates.get() else {
            return Ok(());
        };
        if !gates.has(HookEventName::RunAdmit) {
            return Ok(());
        }
        let ids = orrery_hooks::lifecycle::LifecycleEventIds {
            run_id: Some(run_id.to_owned()),
            ..Default::default()
        };
        let at = self.orchestrator.clock().iso_now();
        let event = orrery_hooks::lifecycle::gate_event(HookEventName::RunAdmit, &at, ids, JsonObject::new());
        let verdict = gates.decide(event, HookDecisionValue::Continue, None).await?;
        if verdict.decision != HookDecisionValue::Block {
            return Ok(());
        }
        let words = GateRefusalWords {
            decided: "refused the run",
            counts_as: "a refusal",
        };
        let refusal = gate_refusal(
            HookEventName::RunAdmit,
            verdict.decided_by.as_ref(),
            &str::to_owned,
            words,
        );
        Err(OrreryError::new(ErrorCode::HookRefused, refusal.message))
    }

    pub async fn run(&self, run_id: &str) -> Result<Run> {
        self.execute(run_id, false).await
    }

    pub async fn resume(&self, run_id: &str) -> Result<Run> {
        self.execute(run_id, true).await
    }

    /// `executeLeased`: what comes before the interpreter, in its order.
    async fn execute(&self, run_id: &str, recovery: bool) -> Result<Run> {
        self.tap.calls.borrow_mut().push(Call::Run);
        let summary = self.orchestrator.get_summary(run_id).await?;
        if is_terminal_status(summary.status) {
            return Ok(self.state(run_id).await);
        }
        let leases = &self.stores().leases;
        let request = LeaseRequest {
            resource: run_lease_resource(run_id),
            holder: self.orchestrator.lease_holder().to_owned(),
            ttl_ms: None,
            note: Some(summary.workflow_id),
        };
        let lease = leases.acquire(request).await?;
        if !owns_lease(&lease, self.orchestrator.lease_holder()) {
            let message = format!("run {run_id} is already being interpreted");
            return Err(OrreryError::new(ErrorCode::RunLeased, message));
        }
        let driven = async {
            let rc = self.context(run_id).await?;
            rc.lease.replace(Some(lease.clone()));
            rc.with_ownership(async || {
                if rc.workspace().root_provisioning.is_some() {
                    let provider = self.orchestrator.workspace_provider.get();
                    provider.validate(&rc.workspace()).await?;
                }
                let runtime = self.admission_execution.borrow().clone().map(Authorized);
                let runtime = runtime
                    .as_ref()
                    .map(|runtime| runtime as &dyn AdmissionExecutionRuntime);
                prepare_admission_execution(self.stores(), &rc, runtime, recovery).await
            })
            .await?;
            self.interpret(&rc).await?;
            Ok(rc.public_state().run)
        }
        .await;
        leases.release(&lease).await?;
        driven
    }

    /// `loadContext`
    async fn context(&self, run_id: &str) -> Result<Rc<RunContext>> {
        let first = EventRange {
            limit: Some(1),
            ..EventRange::default()
        };
        let stores = self.stores();
        let first = stores.events.read_range(run_id, first).await?.into_iter().next();
        let Some(OrreryEventPayload::RunCreated(created)) = first.map(|event| event.payload) else {
            return Err(OrreryError::new(
                ErrorCode::RunNotFound,
                format!("run {run_id} not found"),
            ));
        };
        let RunCreated {
            workflow_id,
            workflow_version,
            workflow_stored,
            ..
        } = &created;
        let stored = *workflow_stored;
        if stored && stores.workflows.get(workflow_id, workflow_version).await?.is_none() {
            return Err(OrreryError::new(
                ErrorCode::WorkflowVersionNotFound,
                "protected execution requires its original stored workflow snapshot",
            ));
        }
        let definition = self
            .orchestrator
            .definition_for(workflow_id, workflow_version, stored)
            .await?;
        let provenance = created.provenance.as_ref().expect("a run of a generation");
        let orchestrator = self.orchestrator.clone();
        let deps = RunContextDeps {
            stores: stores.clone(),
            clock: self.orchestrator.clock().clone(),
            logger: orrery_base::silent_logger(),
            load_state: Rc::new(move |id| {
                let orchestrator = orchestrator.clone();
                Box::pin(async move { orchestrator.get_state(&id).await })
            }),
            work_items: Rc::new(NoWorkItems),
        };
        let rc = RunContext::load(run_id, definition.clone(), deps).await?;
        let generation = self.generations().restore(&provenance.config_generation).await?;
        if workflow_revision(&definition) != provenance.workflow.revision {
            return Err(orrery_store::unavailable());
        }
        rc.generation.replace(Some(generation));
        Ok(rc)
    }

    /// In place of the interpreter: a run does its effect, waits at its gate if it has one, and goes on
    /// from there to its end when it is attached again.
    async fn interpret(&self, rc: &Rc<RunContext>) -> Result<()> {
        let status = rc.state.borrow().run.status;
        match status {
            RunStatus::Created => drop(rc.emit(RunStarted {}).await?),
            RunStatus::Paused => {
                rc.emit(RunResumed {}).await?;
                rc.emit(RunCompleted::new(RunOutcome::Success)).await?;
                return Ok(());
            }
            _ => {}
        }
        self.effects.set(self.effects.get() + 1);
        let effect = self.effect.borrow().clone();
        if let Some(effect) = effect {
            effect().await;
        }
        let waits = rc
            .definition
            .nodes
            .values()
            .any(|node| matches!(node, NodeDef::Gate(_)));
        if waits {
            let reason = Some("waiting for an answer".to_owned());
            rc.emit(RunPaused { reason }).await?;
        } else {
            rc.emit(RunCompleted::new(RunOutcome::Success)).await?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- direct admission

/// A verified caller who owns what they admit: ownership is a record of its own, written once.
pub struct Owner {
    workspace_id: &'static str,
    /// What an owner's record is named, before the run's id.
    ownership: &'static str,
    actor: MutationActor,
    allowance: Option<GitRefAllowance>,
    pub check: Rc<Check>,
    tap: Rc<Tap>,
    execution: Rc<dyn ExecutionStore>,
}

impl Owner {
    pub fn new(stores: &Stores, tap: &Rc<Tap>) -> Rc<Self> {
        let credential = Some("credential-test".to_owned());
        Self::of("workspace-test", "fixture-owner", credential, stores, tap)
    }

    pub fn of(
        workspace_id: &'static str,
        ownership: &'static str,
        credential_id: Option<String>,
        stores: &Stores,
        tap: &Rc<Tap>,
    ) -> Rc<Self> {
        Rc::new(Owner {
            workspace_id,
            ownership,
            actor: MutationActor {
                principal_id: "owner".to_owned(),
                credential_id,
                via: None,
            },
            allowance: None,
            check: Rc::default(),
            tap: tap.clone(),
            execution: stores.execution.clone(),
        })
    }

    /// The same authority, which trusted composition lets name `git_ref` while it names `object`.
    pub fn allowing(&self, git_ref: &str, object: &str) -> Rc<Self> {
        Rc::new(Owner {
            workspace_id: self.workspace_id,
            ownership: self.ownership,
            actor: self.actor.clone(),
            allowance: Some(allowance(git_ref, object)),
            check: self.check.clone(),
            tap: self.tap.clone(),
            execution: self.execution.clone(),
        })
    }

    pub fn record_id(&self, run_id: &str) -> String {
        format!("{}:{run_id}", self.ownership)
    }

    /// `None` while nobody owns the run.
    pub async fn owner_of(&self, run_id: &str) -> Result<Option<Json>> {
        self.execution.get_generation(&self.record_id(run_id)).await
    }
}

pub fn allowance(git_ref: &str, object: &str) -> GitRefAllowance {
    from_value(json!({ "ref": git_ref, "object": object })).expect("an allowance")
}

#[async_trait(?Send)]
impl DirectAdmissionAuthority for Owner {
    fn workspace_id(&self) -> &str {
        self.workspace_id
    }
    fn actor(&self) -> &MutationActor {
        &self.actor
    }
    fn git_ref_allowance(&self) -> Option<&GitRefAllowance> {
        self.allowance.as_ref()
    }
    async fn authorize(&self, command: &DirectAdmissionCommand) -> Result<()> {
        self.check.ask(to_value(command))
    }
    async fn on_run_admitted(&self, run_id: &str) -> Result<()> {
        let own = async {
            match self.owner_of(run_id).await? {
                None => {
                    let owner = json!({ "principalId": "owner" });
                    self.execution.put_generation(&self.record_id(run_id), owner).await
                }
                Some(_) => self.verify_run_admitted(run_id).await,
            }
        };
        self.tap.around(Call::OnRunAdmitted, own).await
    }
    fn verifier(&self) -> Option<&dyn RunAdmissionVerifier> {
        Some(self)
    }
}

#[async_trait(?Send)]
impl RunAdmissionVerifier for Owner {
    async fn verify_run_admitted(&self, run_id: &str) -> Result<()> {
        match self.owner_of(run_id).await? {
            Some(owner) if owner["principalId"] == "owner" => Ok(()),
            _ => Err(run_state("ownership unavailable")),
        }
    }
}

/// The admission service of one process, over claims of its own.
pub struct Service {
    pub claims: Claims,
    pub direct: DirectAdmissionService,
}

impl Service {
    /// Everything it answers is given as the wire has it.
    pub async fn admit(&self, command: &DirectAdmissionCommand, key: &str, owner: &Rc<Owner>) -> Result<Json> {
        let retry = RetryOptions::keyed(key);
        let admitted = self.direct.admit_run(command, retry, owner.clone()).await?;
        Ok(to_value(&admitted))
    }

    pub async fn reconcile(&self, operation_id: &str, owner: &Rc<Owner>) -> Result<Json> {
        let caller = Rc::new(DirectAdmissionCaller(owner.clone()));
        let reconciled = self.claims.reconcile(operation_id, caller);
        let answer = self.direct.with_retry_authority(owner.clone(), reconciled).await?;
        Ok(to_value(&answer))
    }

    pub async fn inspect(&self, operation_id: &str, owner: &Rc<Owner>) -> Result<Json> {
        let caller = DirectAdmissionCaller(owner.clone());
        let inspected = self.claims.inspect(operation_id, &caller);
        let answer = self.direct.with_retry_authority(owner.clone(), inspected).await?;
        Ok(to_value(&answer))
    }
}

#[derive(Default)]
pub struct Setup {
    /// Runs are kept in files too. The claims always are.
    pub on_disk: bool,
    pub strict_inputs: bool,
    /// Each run gets a worktree of its own out of a repository in the directory. It may name these refs.
    pub allowed_refs: Option<Vec<&'static str>>,
    /// The claims' refusals; `RUN_STATE` when absent.
    pub faults: Option<Faults>,
    pub lock_timeout_ms: Option<i64>,
}

/// Direct admission of the workflow `program` in one directory.
pub struct World {
    pub dir: TempWorkspace,
    pub tap: Rc<Tap>,
    pub engine: Rc<Engine>,
    pub launches: Rc<WatchedLaunches>,
    pub owner: Rc<Owner>,
    pub service: Service,
    faults: Faults,
}

impl std::ops::Deref for World {
    type Target = Engine;
    fn deref(&self) -> &Engine {
        &self.engine
    }
}

/// `program`: from its start to its end.
pub fn program(strict_inputs: bool) -> WorkflowDefinition {
    let unknown = if strict_inputs { "reject" } else { "allow" };
    let text = format!(
        r#"
id: program
name: Program
version: "1"
inputSchema:
  unknown: {unknown}
  fields:
    request: {{ type: object }}
    capturedGeneration: {{ type: string }}
    token: {{ type: string, sensitive: true }}
start: s
nodes:
  s: {{ type: start }}
  e: {{ type: end }}
edges: [{{ from: s, to: e }}]
"#
    );
    parse_workflow(&text, "program.yaml").expect("a workflow")
}

pub fn command() -> DirectAdmissionCommand {
    DirectAdmissionCommand {
        workflow_id: "program".to_owned(),
        ..DirectAdmissionCommand::default()
    }
}

impl World {
    pub async fn new(setup: Setup) -> Self {
        let dir = TempWorkspace::new();
        let path = path_of(&dir);
        let tap = Rc::<Tap>::default();
        let provider = setup.allowed_refs.map(|allowed| {
            git(&path, &["init", "-q", "-b", "main"]);
            git(&path, &["commit", "--allow-empty", "-qm", "base"]);
            worktrees(&path, allowed)
        });
        let stores = match setup.on_disk {
            true => stores_in(&path, &tap),
            false => stores_in_memory(&tap),
        };
        let engine = Engine::new(stores, &tap, program(setup.strict_inputs), provider).await;
        let launches = Rc::new(WatchedLaunches {
            generations: engine.generations().clone(),
            tap: tap.clone(),
            starts: Rc::default(),
            unsupported_once: Cell::default(),
        });
        let owner = Owner::new(engine.stores(), &tap);
        // An admitted run may be attached by whoever still has the grant and owns it.
        let current = owner.clone();
        engine.admission_execution.replace(Some(Rc::new(move |policy| {
            let owner = current.clone();
            Box::pin(async move {
                let workflow_id = policy.binding.workflow.id.clone();
                let command = DirectAdmissionCommand {
                    workflow_id,
                    ..DirectAdmissionCommand::default()
                };
                owner.authorize(&command).await?;
                owner.verify_run_admitted(&policy.binding.run_id).await
            })
        })));
        let faults = setup.faults.unwrap_or(Faults::RunState);
        let service = service(&path, &engine, &launches, faults, setup.lock_timeout_ms, setup.on_disk);
        tap.clear();
        World {
            dir,
            tap,
            engine,
            launches,
            owner,
            service,
            faults,
        }
    }

    /// Another service over the same files, which waits this long for a lock.
    pub fn another_service(&self, lock_timeout_ms: i64) -> Service {
        let path = path_of(&self.dir);
        service(
            &path,
            &self.engine,
            &self.launches,
            self.faults,
            Some(lock_timeout_ms),
            true,
        )
    }

    pub async fn admit(&self, command: &DirectAdmissionCommand, key: &str) -> Result<Json> {
        self.service.admit(command, key, &self.owner).await
    }

    pub async fn reconcile(&self, operation_id: &str) -> Json {
        let answer = self.service.reconcile(operation_id, &self.owner).await;
        answer.expect("a reconciled admission")
    }

    pub fn starts(&self) -> usize {
        self.tap.times(&Call::StartRun)
    }

    /// Nothing of a run, an owner or a generation was written since the calls were forgotten.
    #[track_caller]
    pub fn assert_no_writes(&self) {
        let written = |call: &Call| call.mutates() || call.writes_generation();
        let calls: Vec<Call> = self.tap.calls().into_iter().filter(written).collect();
        assert_eq!(calls, []);
    }
}

fn service(
    dir: &str,
    engine: &Rc<Engine>,
    launches: &Rc<WatchedLaunches>,
    faults: Faults,
    lock_timeout_ms: Option<i64>,
    shares_stores: bool,
) -> Service {
    let options = ClaimOptions {
        faults,
        max_claims_per_principal: None,
        lock_timeout_ms,
    };
    let stores = engine.stores();
    let execution: Rc<dyn ExecutionStore> = match shares_stores {
        true => stores.execution.clone(),
        false => Rc::new(orrery_store::FileExecutionStore::new(dir)),
    };
    let claims = Claims::over(dir, execution, &engine.tap, options);
    let direct = DirectAdmissionService::new(stores.clone(), claims.claims.clone(), launches.clone());
    Service {
        direct: direct.expect("the only admission service of these claims"),
        claims,
    }
}

/// Direct admission over stores that are there already: what another process of [`World`]'s test has.
pub fn direct_service(dir: &str, engine: &Rc<Engine>, lock_timeout_ms: i64) -> (Rc<WatchedLaunches>, Service) {
    let launches = Rc::new(WatchedLaunches {
        generations: engine.generations().clone(),
        tap: engine.tap.clone(),
        starts: Rc::default(),
        unsupported_once: Cell::default(),
    });
    let service = service(dir, engine, &launches, Faults::RunState, Some(lock_timeout_ms), true);
    (launches, service)
}

// ---------------------------------------------------------------- git

pub fn git(cwd: &str, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(["-c", "user.name=test", "-c", "user.email=test@example.invalid"])
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("git");
    let (out, err) = (
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(output.status.success(), "git {args:?}: {err}");
    out.trim().to_owned()
}

fn worktrees(repo: &str, allowed_refs: Vec<&str>) -> Rc<dyn WorkspaceProvider> {
    let host = orrery_contracts::agents::LocalHost::new("local".to_owned());
    let host = Rc::new(orrery_hosts::LocalHost::new(host));
    Rc::new(GitWorktreeProvider::new(GitWorktreeProviderOptions {
        worktree_root: Some(format!("{repo}/trees")),
        isolate_roots: true,
        allowed_refs: allowed_refs.into_iter().map(str::to_owned).collect(),
        ..GitWorktreeProviderOptions::new(host, repo)
    }))
}

// ---------------------------------------------------------------- another process

/// What the environment of another process names its part by.
const PART: &str = "ORRERY_TEST_PART";
/// Starts a line that is a message; the test harness writes lines of its own.
const MESSAGE: &str = "@@";

/// Another process: this test program again, running only the test `name`, which finds its part in
/// [`part`]. It tells what it reached, and waits there until it is released or killed.
pub struct Worker {
    child: tokio::process::Child,
    input: tokio::process::ChildStdin,
    output: tokio::io::Lines<tokio::io::BufReader<tokio::process::ChildStdout>>,
    messages: Vec<Json>,
}

impl Worker {
    pub fn start(name: &str, part: Json) -> Self {
        use tokio::io::AsyncBufReadExt as _;

        let mut child = tokio::process::Command::new(std::env::current_exe().expect("this program"))
            .args(["--exact", name, "--nocapture"])
            .env(PART, stringify(&part))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("another process");
        let output = child.stdout.take().expect("its output");
        Worker {
            input: child.stdin.take().expect("its input"),
            output: tokio::io::BufReader::new(output).lines(),
            child,
            messages: Vec::new(),
        }
    }

    pub fn pid(&self) -> u32 {
        self.child.id().expect("a running process")
    }

    /// The data of the next message of this kind.
    pub async fn wait(&mut self, kind: &str) -> Json {
        // The deadline only bounds a broken barrier; it never orders the tested race.
        let limit = std::time::Duration::from_secs(15);
        let waited = tokio::time::timeout(limit, async {
            loop {
                if let Some(at) = self.messages.iter().position(|message| message["type"] == kind) {
                    return self.messages.remove(at)["data"].take();
                }
                let line = self.output.next_line().await.expect("its output");
                let line = line.unwrap_or_else(|| panic!("the process ended before {kind}"));
                if let Some(message) = line.strip_prefix(MESSAGE) {
                    self.messages.push(orrery_js::json::parse(message).expect("a message"));
                }
            }
        });
        waited.await.unwrap_or_else(|_| panic!("timed out waiting for {kind}"))
    }

    /// Whether a message of this kind came before the last one waited for.
    pub fn told(&self, kind: &str) -> bool {
        self.messages.iter().any(|message| message["type"] == kind)
    }

    pub async fn release(&mut self, kind: &str) {
        use tokio::io::AsyncWriteExt as _;

        let line = format!("{kind}\n");
        self.input.write_all(line.as_bytes()).await.expect("a waiting process");
        self.input.flush().await.expect("a waiting process");
    }

    pub async fn closed(&mut self) -> std::process::ExitStatus {
        self.child.wait().await.expect("its exit")
    }

    /// SIGKILL: nothing of the process gets to run any more.
    pub async fn kill(&mut self) -> std::process::ExitStatus {
        self.child.start_kill().expect("a running process");
        self.closed().await
    }
}

/// In the other process: whoever started it.
pub struct Parent(tokio::sync::Mutex<tokio::sync::mpsc::UnboundedReceiver<String>>);

/// The part this process was started for. `None` in the test run itself.
pub fn part() -> Option<(Json, Rc<Parent>)> {
    let part = std::env::var(PART).ok()?;
    let (sender, releases) = tokio::sync::mpsc::unbounded_channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let (Ok(line), false) = (line, sender.is_closed()) else {
                return;
            };
            let _ = sender.send(line);
        }
    });
    let part = orrery_js::json::parse(&part).expect("a part");
    Some((part, Rc::new(Parent(tokio::sync::Mutex::new(releases)))))
}

impl Parent {
    pub fn tell(&self, kind: &str, data: Json) {
        println!("\n{MESSAGE}{}", stringify(&json!({ "type": kind, "data": data })));
    }

    /// Tell it, and wait to be released.
    pub async fn gate(&self, kind: &str, data: Json) {
        let mut releases = self.0.lock().await;
        self.tell(kind, data);
        loop {
            match releases.recv().await {
                Some(released) if released == kind => return,
                Some(_) => {}
                // Whoever started this is gone.
                None => std::process::exit(0),
            }
        }
    }
}

/// `appendFile(file, line + "\n")`
pub fn append_line(file: &str, line: &str) {
    use std::io::Write as _;

    let file = std::fs::OpenOptions::new().create(true).append(true).open(file);
    writeln!(file.expect("a file"), "{line}").expect("a written line");
}
