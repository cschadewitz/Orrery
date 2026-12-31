//! What the suites over the revision runtime and the file stores share: a run that waits at a gate which
//! takes a correction, and the revision service over it with every call that a test looks at watched.

use std::cell::{Cell, RefCell};
use std::ops::Deref;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_admission::admission_retry::RegisteredRetryClaims;
use orrery_admission::revision::delivery::RevisionDeliveryAuthority;
use orrery_admission::revision::input::{
    AuthorizeRun, RevisionAccess, RevisionAccessSource, RevisionGrants, RevisionInputService, RevisionJournal,
    RevisionServiceOptions, RevisionWork, Stale, register_revision_input_operation,
};
use orrery_admission::revision::runtime::{RevisionRuntime, RevisionRuntimeOptions};
use orrery_admission::revision::seam::RevisionStepRuntime as _;
use orrery_base::{
    Clock, ErrorCode, Json, JsonObject, LocalBoxFuture, OrreryError, Promise, Result, Subscription, Work, json,
    silent_logger, system_clock,
};
use orrery_core::events::reduce_run;
use orrery_core::workflow::parse_workflow;
use orrery_js::json::from_value;
use orrery_model::admission_retry::{
    FreshValidation, RetryAuthority, RetryClaim, RetryClaimFinder, RetryClaimStore, RetryClaims, RetryContext,
    RetryOperation, RetryOperationKind, RetryOptions, RetryPhase, RetryRecord, RetryResult, RetryScope,
    RetryTombstones,
};
use orrery_model::revision_input::{
    PendingRevisionTarget, ReplacePendingRevisionCommand, RevisionCommand, RevisionPayload, RevisionReceipt,
};
use orrery_model::{
    EventJournalCorrelation, GateOption, HumanRequested, HumanRequestedKind, MutationActor, OrreryEvent,
    OrreryEventInput, OrreryEventPayload, OrreryEventType, RunState, StepScheduled, StepStarted,
};
use orrery_run::human_input::{HumanInputKind, HumanInputQuery};
use orrery_run::run_context::{RunContext, RunContextDeps, WorkItemProjectionSink};
use orrery_store::{
    DurableEventAppend, EventFilter, EventJournal, EventListener, EventObservations, EventRange, EventStore, EventSync,
    FileRetryClaimStore, Lease, LeaseRequest, LeaseStore, RetryClaimStoreOptions, Stores, execution_events,
    file_stores,
};
use orrery_sys::crypto::random_uuid;
use orrery_testkit::TempWorkspace;

use super::admission::{Caller, Check, Faults, path_of};

// ---------------------------------------------------------------- watched calls

type Act<A> = Box<dyn FnOnce(A) -> LocalBoxFuture<'static, Result<()>>>;

/// `vi.spyOn` of one method, called about an `A`: how often it was called, and what a test does before or
/// after the next call.
pub struct Spy<A = ()> {
    calls: Cell<usize>,
    before: RefCell<Option<Act<A>>>,
    after: RefCell<Option<Act<A>>>,
}

impl<A> Default for Spy<A> {
    fn default() -> Self {
        Spy {
            calls: Cell::default(),
            before: RefCell::default(),
            after: RefCell::default(),
        }
    }
}

impl<A: Clone + 'static> Spy<A> {
    pub fn calls(&self) -> usize {
        self.calls.get()
    }

    /// Before the next call does anything. An error is what the call answers.
    pub fn before_next<F: Future<Output = Result<()>> + 'static>(&self, act: impl FnOnce(A) -> F + 'static) {
        self.before.replace(Some(Box::new(move |about| Box::pin(act(about)))));
    }

    /// After the next call did its work, before its caller has the answer.
    pub fn after_next<F: Future<Output = Result<()>> + 'static>(&self, act: impl FnOnce(A) -> F + 'static) {
        self.after.replace(Some(Box::new(move |about| Box::pin(act(about)))));
    }

    /// The next call does its work, and its caller never learns that.
    pub fn lose_next_answer(&self) {
        self.after_next(async |_| Err(OrreryError::plain("acknowledgement lost")));
    }

    async fn around<T>(&self, about: A, work: impl Future<Output = Result<T>>) -> Result<T> {
        self.calls.set(self.calls.get() + 1);
        let before = self.before.take();
        if let Some(act) = before {
            act(about.clone()).await?;
        }
        let answer = work.await?;
        let after = self.after.take();
        if let Some(act) = after {
            act(about).await?;
        }
        Ok(answer)
    }
}

#[derive(Default)]
pub struct OperationSpies {
    pub validate_fresh: Spy,
    pub prepare: Spy,
    pub recover: Spy,
}

#[derive(Default)]
pub struct Spies {
    /// `events.appendDurableUnique`
    pub append: Spy,
    /// `events.synchronizeJournal`
    pub synchronize: Spy,
    pub acquire: Spy,
    pub release: Spy<Lease>,
    /// `claimStore.claim`
    pub claim: Spy,
    /// `claimStore.write` of a claim that is bound.
    pub bound: Spy,
    /// `claimStore.write` of a claim that is accepted.
    pub accepted: Spy,
    /// What `claimStore.read` answers instead of what is stored.
    pub claim_read: RefCell<Option<RetryRecord>>,
    /// `claims.execute`
    pub execute: Spy,
    /// `journal.withRun`
    pub journal: Spy,
    pub submit: OperationSpies,
    pub replace: OperationSpies,
}

impl Spies {
    /// `claimStore.write`, whatever the claim is then.
    pub fn claim_writes(&self) -> usize {
        self.bound.calls() + self.accepted.calls()
    }

    /// Forget the calls so far.
    pub fn clear(&self) {
        let (submit, replace) = (&self.submit, &self.replace);
        let operations = [submit, replace].map(|own| [&own.validate_fresh, &own.prepare, &own.recover]);
        let own = [&self.append, &self.synchronize, &self.acquire, &self.claim];
        let more = [&self.bound, &self.accepted, &self.execute, &self.journal];
        for spy in operations.into_iter().flatten().chain(own).chain(more) {
            spy.calls.set(0);
        }
        self.release.calls.set(0);
    }

    /// Nothing was published, claimed, prepared or recovered since the calls were forgotten.
    #[track_caller]
    pub fn assert_no_effects(&self) {
        assert_eq!(self.append.calls(), 0, "a marker was appended");
        assert_eq!(self.claim_writes(), 0, "a claim was written");
        for (own, kind) in [(&self.submit, "submission"), (&self.replace, "replacement")] {
            assert_eq!(own.prepare.calls(), 0, "a {kind} was prepared");
            assert_eq!(own.recover.calls(), 0, "a {kind} was recovered");
        }
    }
}

/// A store, a journal or claims that are watched.
pub struct Watched<T: ?Sized> {
    inner: Rc<T>,
    spies: Rc<Spies>,
}

impl<T: ?Sized> Watched<T> {
    fn new(inner: Rc<T>, spies: &Rc<Spies>) -> Rc<Self> {
        let spies = spies.clone();
        Rc::new(Watched { inner, spies })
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
        self.inner.event_sync()
    }
    fn journal(&self) -> Option<&dyn EventJournal> {
        Some(self)
    }
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        self.inner.append(input).await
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

impl Watched<dyn EventStore> {
    fn own_journal(&self) -> &dyn EventJournal {
        self.inner.journal().expect("a store that publishes durably")
    }
}

#[async_trait(?Send)]
impl EventJournal for Watched<dyn EventStore> {
    async fn synchronize_journal(&self, run_id: &str, correlation: &EventJournalCorrelation) -> Result<()> {
        let synchronized = self.own_journal().synchronize_journal(run_id, correlation);
        self.spies.synchronize.around((), synchronized).await
    }
    async fn append_durable_unique(&self, input: OrreryEventInput, options: DurableEventAppend) -> Result<OrreryEvent> {
        let appended = self.own_journal().append_durable_unique(input, options);
        self.spies.append.around((), appended).await
    }
}

#[async_trait(?Send)]
impl LeaseStore for Watched<dyn LeaseStore> {
    fn clock(&self) -> Option<Rc<dyn Clock>> {
        self.inner.clock()
    }
    async fn with_ownership(&self, lease: &Lease, write: Work<'_>) -> Result<()> {
        self.inner.with_ownership(lease, write).await
    }
    async fn acquire(&self, request: LeaseRequest) -> Result<Lease> {
        self.spies.acquire.around((), self.inner.acquire(request)).await
    }
    async fn renew(&self, lease: &Lease) -> Result<Option<Lease>> {
        self.inner.renew(lease).await
    }
    async fn release(&self, lease: &Lease) -> Result<()> {
        let released = self.inner.release(lease);
        self.spies.release.around(lease.clone(), released).await
    }
    async fn get(&self, resource: &str) -> Result<Option<Lease>> {
        self.inner.get(resource).await
    }
    async fn list(&self) -> Result<Vec<Lease>> {
        self.inner.list().await
    }
    async fn force_release(&self, resource: &str) -> Result<Option<Lease>> {
        self.inner.force_release(resource).await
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
        self.spies.claim.around((), claimed).await
    }
    async fn read(&self, operation_id: &str) -> Result<Option<RetryRecord>> {
        let instead = self.spies.claim_read.borrow().clone();
        match instead {
            Some(record) => Ok(Some(record)),
            None => self.inner.read(operation_id).await,
        }
    }
    async fn lock(&self, operation_id: &str, action: Work<'_>) -> Result<()> {
        self.inner.lock(operation_id, action).await
    }
    async fn write(&self, record: &RetryRecord) -> Result<()> {
        let spy = match record.phase {
            RetryPhase::Accepted => &self.spies.accepted,
            RetryPhase::Bound | RetryPhase::Claimed => &self.spies.bound,
        };
        spy.around((), self.inner.write(record)).await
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
impl RetryClaims for Watched<RegisteredRetryClaims> {
    async fn execute(
        &self,
        operation: Rc<dyn RetryOperation>,
        command: Json,
        retry: RetryOptions,
        authority: Rc<dyn RetryAuthority>,
    ) -> Result<RetryResult<Json>> {
        let executed = self.inner.execute(operation, command, retry, authority);
        self.spies.execute.around((), executed).await
    }
}

#[async_trait(?Send)]
impl RevisionJournal for Watched<dyn RevisionJournal> {
    async fn with_run(&self, run_id: &str, work: RevisionWork<'_>) -> Result<()> {
        let worked = self.inner.with_run(run_id, work);
        self.spies.journal.around((), worked).await
    }
}

#[async_trait(?Send)]
impl RetryOperation for Watched<dyn RetryOperation> {
    fn kind(&self) -> RetryOperationKind {
        self.inner.kind()
    }
    fn canonicalize(&self, command: &Json) -> Result<Json> {
        self.inner.canonicalize(command)
    }
    fn validates_fresh(&self) -> bool {
        self.inner.validates_fresh()
    }
    async fn validate_fresh(&self, command: Json) -> Result<()> {
        let validated = self.inner.validate_fresh(command);
        self.own().validate_fresh.around((), validated).await
    }
    async fn prepare(&self, command: Json, context: Rc<dyn RetryContext>) -> Result<Json> {
        let prepared = self.inner.prepare(command, context);
        self.own().prepare.around((), prepared).await
    }
    async fn recover(&self, command: Json, context: Rc<dyn RetryContext>) -> Result<Json> {
        let recovered = self.inner.recover(command, context);
        self.own().recover.around((), recovered).await
    }
}

impl Watched<dyn RetryOperation> {
    fn own(&self) -> &OperationSpies {
        match self.inner.kind() {
            RetryOperationKind::RevisionReplace => &self.spies.replace,
            _ => &self.spies.submit,
        }
    }
}

// ---------------------------------------------------------------- the service of one process

/// The person whose request the service answers, with live grants on every run.
#[derive(Default)]
pub struct Person {
    pub mutate: Check,
}

#[async_trait(?Send)]
impl RevisionAccess for Person {
    fn principal_id(&self) -> &str {
        "user"
    }
    fn workspace_id(&self) -> &str {
        "workspace"
    }
    async fn actor(&self) -> Result<MutationActor> {
        Ok(MutationActor::new("user".to_owned()))
    }
    async fn read(&self, _: &str) -> Result<RevisionGrants> {
        Ok(RevisionGrants {
            content: true,
            mutate: true,
        })
    }
    async fn mutate(&self, run_id: &str) -> Result<()> {
        self.mutate.ask(run_id.into())
    }
}

struct Anyone;

#[async_trait(?Send)]
impl RevisionDeliveryAuthority for Anyone {
    async fn authorize(&self, _: &str) -> Result<()> {
        Ok(())
    }
}

pub fn stale() -> Stale {
    Rc::new(|| OrreryError::new(ErrorCode::RevisionStale, "stale"))
}

/// How the service comes to its claims.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Composition {
    /// Directly. The registered operations ask for the person's grants themselves.
    Registered,
    /// Through the runtime's fence: a refused run lease takes no claim.
    Fenced,
}

/// The runtime, the claims and the service as one process has them over the stores in a directory.
pub struct Party {
    pub spies: Rc<Spies>,
    pub stores: Rc<Stores>,
    pub runtime: RevisionRuntime,
    /// `runtime.journal`, watched.
    pub journal: Rc<dyn RevisionJournal>,
    pub claim_store: Rc<Watched<FileRetryClaimStore>>,
    pub claims: Rc<RegisteredRetryClaims>,
    pub service: RevisionInputService,
    pub person: Rc<Person>,
    /// Who submits.
    pub authority: Rc<Caller>,
}

impl Party {
    pub fn over(dir: &str, composition: Composition) -> Self {
        let spies = Rc::<Spies>::default();
        let mut stores = file_stores(dir, None, None).unwrap();
        stores.events = Watched::new(stores.events, &spies);
        stores.leases = Watched::new(stores.leases, &spies);
        let stores = Rc::new(stores);
        let runtime = RevisionRuntime::new(RevisionRuntimeOptions {
            stores: stores.clone(),
            authorize_execution: Rc::new(Anyone),
            clock: None,
            stale: None,
        })
        .unwrap();
        let journal: Rc<dyn RevisionJournal> = Watched::new(runtime.journal(), &spies);
        let claim_store = FileRetryClaimStore::new(RetryClaimStoreOptions {
            store_dir: dir.to_owned(),
            execution: stores.execution.clone(),
            faults: Rc::new(Faults::Retry),
            limits: None,
            lock_timeout_ms: None,
        });
        let claim_store = Watched::new(Rc::new(claim_store.unwrap()), &spies);
        let claims = Rc::new(RegisteredRetryClaims::new(claim_store.clone(), Rc::new(Faults::Retry)));
        let watched: Rc<dyn RetryClaims> = Watched::new(claims.clone(), &spies);
        let fenced = composition == Composition::Fenced;
        let retries = if fenced {
            runtime.fence_retries(watched)
        } else {
            watched
        };
        let options = RevisionServiceOptions {
            journal: journal.clone(),
            read_journal: None,
            assert_retry_fence: fenced.then(|| runtime.assert_retry_fence()),
            stale: stale(),
            now: None,
        };
        let person = Rc::<Person>::default();
        let mut service = RevisionInputService::new(options, retries, RevisionAccessSource::Fixed(person.clone()));
        let grants = person.clone();
        let authorize: AuthorizeRun = Rc::new(move |run_id| {
            let grants = grants.clone();
            Box::pin(async move { grants.mutate(&run_id).await })
        });
        for operation in [&mut service.submit_operation, &mut service.replace_operation] {
            *operation = Watched::new(operation.clone(), &spies);
            let authorize = (!fenced).then(|| authorize.clone());
            register_revision_input_operation(&claims, operation, journal.clone(), authorize).unwrap();
        }
        Party {
            spies,
            stores,
            runtime,
            journal,
            claim_store,
            claims,
            service,
            person,
            authority: Caller::new("user", "workspace"),
        }
    }

    pub async fn submit_as(&self, command: &RevisionCommand, key: &str) -> Result<RetryResult<RevisionReceipt>> {
        let retry = RetryOptions::keyed(key);
        self.service.submit(command, retry, self.authority.clone()).await
    }

    pub async fn replace_as(
        &self,
        command: &ReplacePendingRevisionCommand,
        key: &str,
    ) -> Result<RetryResult<RevisionReceipt>> {
        let retry = RetryOptions::keyed(key);
        self.service
            .replace_pending(command, retry, self.authority.clone())
            .await
    }

    pub async fn claimed(&self) -> Vec<String> {
        self.claim_store.batch().await.unwrap()
    }

    pub async fn claim(&self, operation_id: &str) -> RetryRecord {
        self.claim_store.read(operation_id).await.unwrap().expect("a claim")
    }

    pub async fn lease(&self) -> Option<Lease> {
        self.stores.leases.get("run:run").await.unwrap()
    }
}

// ---------------------------------------------------------------- a run that waits at its gate

const WORKFLOW: &str = r#"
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
  - {from: gate, to: agent, when: "choice == 'changes'"}
  - {from: gate, to: end, when: "choice == 'done'"}
  - {from: agent, to: end}
"#;

const EVENTS: &str = "runs/run.jsonl";

struct NoWorkItems;

#[async_trait(?Send)]
impl WorkItemProjectionSink for NoWorkItems {
    async fn project(&self, _: &Stores, _: &RunState, _: &str, _: &str) -> Result<()> {
        Ok(())
    }
}

/// The run `run`, whose gate `gate-step` asked `ask` and declared that it takes a correction.
pub struct Fixture {
    pub dir: TempWorkspace,
    party: Party,
    pub command: RevisionCommand,
    /// The public log before the gate declared its boundary, and before anything was submitted.
    pub before_boundary: String,
    pub before_commit: String,
}

impl Deref for Fixture {
    type Target = Party;
    fn deref(&self) -> &Party {
        &self.party
    }
}

impl Fixture {
    pub async fn new(composition: Composition) -> Rc<Self> {
        let dir = TempWorkspace::new();
        let party = Party::over(&path_of(&dir), composition);
        let before_boundary = wait_at_gate(&dir, &party).await;
        let boundary = party.runtime.read_boundaries("run").await.unwrap().remove(0);
        let before_commit = dir.read(EVENTS);
        party.spies.clear();
        Rc::new(Fixture {
            command: RevisionCommand {
                target: boundary.target,
                action_id: "changes".to_owned(),
                payload: text("PRIVATE CORRECTION"),
                supersedes_revision_id: None,
            },
            dir,
            party,
            before_boundary,
            before_commit,
        })
    }

    pub async fn submit(&self) -> Result<RetryResult<RevisionReceipt>> {
        self.submit_as(&self.command, "submit").await
    }

    /// The public log as it is on disk.
    pub fn log(&self) -> String {
        self.dir.read(EVENTS)
    }

    pub fn rewrite_log(&self, text: &str) {
        self.dir.write(EVENTS, text);
    }
}

/// Drives the run to its gate and declares the boundary. Returns the public log from just before that.
async fn wait_at_gate(dir: &TempWorkspace, party: &Party) -> String {
    let stores = &party.stores;
    let definition = parse_workflow(WORKFLOW, "revise.yaml").unwrap();
    let created = json!({
        "workflowId": definition.id,
        "workflowVersion": definition.version,
        "vars": {},
        "workspace": { "hostId": "local", "cwd": dir.path() },
        "provenance": {
            "configGeneration": "generation",
            "workflow": { "id": definition.id, "version": definition.version, "revision": "workflow-revision" },
            "inputs": [],
            "selections": [],
        },
    });
    for (kind, payload) in [
        (OrreryEventType::RunCreated, created),
        (OrreryEventType::RunStarted, json!({})),
    ] {
        let payload = OrreryEventPayload::read(kind, payload).unwrap();
        stores
            .events
            .append(OrreryEventInput::new("run", payload))
            .await
            .unwrap();
    }
    let read = stores.clone();
    let deps = RunContextDeps {
        stores: stores.clone(),
        clock: system_clock(),
        logger: silent_logger(),
        load_state: Rc::new(move |id| {
            let stores = read.clone();
            Box::pin(async move {
                let events = stores.events.read(&id).await?;
                reduce_run(&execution_events(events, &*stores.execution).await?)
            })
        }),
        work_items: Rc::new(NoWorkItems),
    };
    let rc = RunContext::load("run", definition.into(), deps).await.unwrap();
    let lease = LeaseRequest {
        resource: "run:run".to_owned(),
        holder: random_uuid(),
        ..LeaseRequest::default()
    };
    let lease = stores.leases.acquire(lease).await.unwrap();
    rc.lease.replace(Some(lease.clone()));
    let step = "gate-step".to_owned();
    let scheduled = StepScheduled::new(step.clone(), "gate".to_owned(), "gate".to_owned(), 1);
    rc.emit(scheduled).await.unwrap();
    rc.emit(StepStarted::new(step.clone())).await.unwrap();
    let options: Vec<GateOption> = from_value(json!([
        { "id": "changes", "label": "Changes" },
        { "id": "done", "label": "Done" },
    ]))
    .unwrap();
    let (request, question) = ("ask".to_owned(), "Continue?".to_owned());
    let requested = HumanRequested {
        options: options.clone(),
        ..HumanRequested::new(
            step.clone(),
            request.clone(),
            HumanRequestedKind::Decision,
            question.clone(),
        )
    };
    rc.emit(requested).await.unwrap();
    let before_boundary = dir.read(EVENTS);
    let query = HumanInputQuery {
        run_id: "run".to_owned(),
        step_run_id: step.clone(),
        request_id: request,
        kind: HumanInputKind::Decision,
        question,
        options,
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
    let waiting = rc.state.borrow().steps[&step].clone();
    let declare = party.runtime.for_step(&rc, &waiting).declare_revision;
    let declare = declare.expect("a gate that takes a correction");
    declare(Rc::new(query)).await.unwrap();
    stores.leases.release(&lease).await.unwrap();
    before_boundary
}

/// Waits for a call to come to where the test holds it. The deadline only bounds a broken barrier; it never
/// orders what is tested.
pub async fn reached(barrier: Promise<()>) {
    let reached = tokio::time::timeout(Duration::from_secs(15), barrier).await;
    reached.expect("the call came to where it is held");
}

// ---------------------------------------------------------------- commands and answers

pub fn text(text: &str) -> RevisionPayload {
    RevisionPayload::Text { text: text.to_owned() }
}

#[track_caller]
pub fn receipt(answer: &RetryResult<RevisionReceipt>) -> &RevisionReceipt {
    answer.result().expect("a resolved receipt")
}

/// The command that puts `payload` in the place of the correction that `receipt` is of.
pub fn replacement(receipt: &RevisionReceipt, payload: &str) -> ReplacePendingRevisionCommand {
    ReplacePendingRevisionCommand {
        target: PendingRevisionTarget {
            run_id: receipt.target.run_id.clone(),
            destination_id: receipt.target.destination_id.clone(),
            attempt_id: receipt.attempt_id.clone(),
            revision_id: receipt.revision_id.clone(),
        },
        expected_revision: receipt.expected_revision.clone(),
        payload: text(payload),
    }
}

/// `{ ...first, replayed: true }`
#[track_caller]
pub fn again<T: Clone>(first: &RetryResult<T>) -> RetryResult<T> {
    let mut again = first.clone();
    match &mut again {
        RetryResult::Resolved { replayed, .. } => *replayed = true,
        RetryResult::InProgress { .. } => panic!("not resolved"),
    }
    again
}

/// Accepted just now, and not found again.
#[track_caller]
pub fn assert_accepted(answer: &RetryResult<RevisionReceipt>) {
    let fresh = matches!(answer, RetryResult::Resolved { replayed: false, .. });
    assert!(fresh, "{answer:?}");
}
