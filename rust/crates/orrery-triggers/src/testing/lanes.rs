//! What the tests of the batcher, the dispatcher and the recovery sweep share: one binding, its
//! stores, a leased writer, and the daemon around them as each test needs it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Deref;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock, FakeClock, LocalBoxFuture, OrreryError, Result};
use orrery_js::date;
use orrery_model::{
    FeedbackActor, FeedbackActorType, FeedbackBatch, FeedbackBatchEvent, FeedbackBinding, FeedbackBindingBaseline,
    FeedbackBindingPrincipal, FeedbackBindingReviewers, FeedbackBindingState, FeedbackDispatchIntent,
    FeedbackDispatchIntentCommand, FeedbackDispatchIntentCommandVars, FeedbackEvent, FeedbackEventKind,
    FeedbackEventSource, FeedbackEventState, FeedbackEventSubject, FeedbackLane, FeedbackLaneKey, FeedbackLaneQuota,
    FeedbackLaneState, FeedbackLimits, FeedbackProvider, FeedbackReasonCode, FeedbackReviewState,
};
use orrery_store::{
    FeedbackBatchContent, FeedbackLaneStore, FeedbackLaneWriter, FileFeedbackBindingStore, InMemoryDocumentStore,
    InMemoryLeaseStore, IntakeEntry, JsonFileDocumentStore, Lease, LeaseRequest, LeaseStore, feedback_batch_id,
    stored_feedback_batch_schema, stored_feedback_intent_schema, stored_feedback_lane_schema,
};
use tempfile::TempDir;
use tokio::sync::Barrier;

use super::intake::SHA_A;
use crate::batcher::{
    FeedbackBatcher, FeedbackBatcherDeps, FeedbackBatcherHost, FeedbackBindings, FeedbackIntakeSource,
    FeedbackRevalidation,
};
use crate::dispatcher::{
    FeedbackAdmissionAnswer, FeedbackAdmissionRefusal, FeedbackDispatchBoundary, FeedbackDispatcher,
    FeedbackDispatcherDeps, FeedbackDispatcherHost, FeedbackPullRequestNow, feedback_idempotency_key,
};

pub const SECOND: i64 = 1000;
/// When the fixtures below were stored.
pub const AT: &str = "2026-12-10T12:00:00.000Z";

pub fn digest(of: &str) -> String {
    format!("sha256:{}", of.repeat(64))
}

pub fn clock_at(time: &str) -> FakeClock {
    FakeClock::at(date::parse(time).unwrap())
}

pub fn binding() -> FeedbackBinding {
    let limits = FeedbackLimits {
        runs_per_repository: 2,
        batches_per_pr_per_day: 6,
        rounds: 3,
    };
    FeedbackBinding {
        binding_id: "fb-1".to_owned(),
        revision: 4,
        provider: FeedbackProvider::Github,
        repository_id: 7001,
        repository_name: "acme/widgets".to_owned(),
        workspace_id: "ws_1".to_owned(),
        state: FeedbackBindingState::Enabled,
        reason: None,
        reviewers: vec![FeedbackBindingReviewers {
            id: 5001,
            login: "reviewer-a".to_owned(),
        }],
        token_account_id: 6001,
        source_secret: "gh-read".to_owned(),
        publish_secret: "gh-write".to_owned(),
        workflow_id: "address-feedback".to_owned(),
        agent_id: "codex".to_owned(),
        prepare: None,
        verify: vec![vec!["pnpm".to_owned(), "test".to_owned()]],
        profile_digest: digest("d"),
        protected_branches: ["main", "master", "release/*"].map(str::to_owned).into(),
        protected_paths: vec![],
        opt_out_label_id: None,
        limits,
        baseline: Some(FeedbackBindingBaseline {
            max_pr_number: 1,
            completed_at: "2026-12-10T00:00:00Z".to_owned(),
        }),
        principal: Some(FeedbackBindingPrincipal {
            id: "feedback-trigger.fb-1".to_owned(),
            credential_id: "cred_1".to_owned(),
        }),
    }
}

/// `binding()`, disabled.
pub fn disabled() -> FeedbackBinding {
    FeedbackBinding {
        state: FeedbackBindingState::Disabled,
        ..binding()
    }
}

/// An accepted `CHANGES_REQUESTED` review of `binding()`'s reviewer.
pub fn review_event(pr_number: i64, native_id: i64) -> FeedbackEvent {
    FeedbackEvent {
        event_id: format!("fev_{native_id}"),
        source: FeedbackEventSource {
            provider: FeedbackProvider::Github,
            binding_id: "fb-1".to_owned(),
            repository_id: 7001,
        },
        subject: FeedbackEventSubject {
            pr_number,
            pr_node_id: format!("PR_{pr_number}"),
        },
        kind: FeedbackEventKind::Review,
        native_id,
        review_id: None,
        review_state: Some(FeedbackReviewState::ChangesRequested),
        actor: FeedbackActor {
            id: 5001,
            login: "reviewer-a".to_owned(),
            r#type: FeedbackActorType::User,
        },
        observed_at: "2026-12-10T12:00:00Z".to_owned(),
        observation_seq: 0,
        head_sha: SHA_A.to_owned(),
        content_digest: digest("b"),
        payload_ref: Some(format!("feedback/{native_id}")),
        state: FeedbackEventState::Accepted,
        reason: None,
    }
}

pub fn key_of(pr_number: i64) -> FeedbackLaneKey {
    FeedbackLaneKey {
        workspace_id: "ws_1".to_owned(),
        repository_id: 7001,
        pr_number,
    }
}

/// The first batch of `key`'s lane, with one event.
pub fn batch_for(key: &FeedbackLaneKey) -> FeedbackBatch {
    let mut batch = FeedbackBatch {
        batch_id: String::new(),
        lane: key.clone(),
        sequence: 1,
        head_sha: SHA_A.to_owned(),
        binding_id: "fb-1".to_owned(),
        binding_revision: 4,
        profile_digest: digest("d"),
        rule_version: 1,
        events: vec![FeedbackBatchEvent {
            event_id: format!("fev_{}", key.pr_number),
            kind: FeedbackEventKind::Review,
            native_id: key.pr_number,
            content_digest: digest("b"),
        }],
        sealed_at: AT.to_owned(),
    };
    batch.batch_id = feedback_batch_id(&FeedbackBatchContent::of(&batch));
    batch
}

/// The dispatch intent of `batch`, not yet asked for.
pub fn intent_for(batch: &FeedbackBatch) -> FeedbackDispatchIntent {
    FeedbackDispatchIntent {
        batch_id: batch.batch_id.clone(),
        lane: batch.lane.clone(),
        idempotency_key: feedback_idempotency_key(&batch.batch_id),
        principal_id: "feedback-trigger.fb-1".to_owned(),
        command: FeedbackDispatchIntentCommand {
            workflow_id: "address-feedback".to_owned(),
            expected_workflow_revision: "rev-1".to_owned(),
            git_ref: "refs/heads/feature/x".to_owned(),
            expected_git_ref_object: SHA_A.to_owned(),
            vars: FeedbackDispatchIntentCommandVars {
                batch_id: batch.batch_id.clone(),
                repository_id: 7001,
                pr_number: batch.lane.pr_number,
            },
        },
        created_at: AT.to_owned(),
        receipt: None,
    }
}

/// The lane of `batch`, which it holds in `state`.
pub fn lane_with(batch: &FeedbackBatch, state: FeedbackLaneState) -> FeedbackLane {
    FeedbackLane {
        key: batch.lane.clone(),
        generation: 0,
        fence: 1,
        state,
        reason: None,
        active_batch_id: Some(batch.batch_id.clone()),
        last_sequence: 1,
        pending: vec![],
        pending_first_at: None,
        pending_last_at: None,
        rounds: 1,
        quota: FeedbackLaneQuota {
            day: "2026-12-10".to_owned(),
            batches: 1,
        },
        updated_at: AT.to_owned(),
    }
}

pub fn memory_lanes() -> Rc<FeedbackLaneStore> {
    let intents = Rc::new(InMemoryDocumentStore::new());
    Rc::new(FeedbackLaneStore::new(
        Rc::new(InMemoryDocumentStore::new()),
        Rc::new(InMemoryDocumentStore::new()),
        Some(intents),
    ))
}

/// The lanes in `dir`'s files, opened as another process would.
pub fn file_lanes(dir: &TempDir) -> Rc<FeedbackLaneStore> {
    let file = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
    let intents = JsonFileDocumentStore::new(file("intents.json"), stored_feedback_intent_schema);
    Rc::new(FeedbackLaneStore::new(
        Rc::new(JsonFileDocumentStore::new(
            file("lanes.json"),
            stored_feedback_lane_schema,
        )),
        Rc::new(JsonFileDocumentStore::new(
            file("batches.json"),
            stored_feedback_batch_schema,
        )),
        Some(Rc::new(intents)),
    ))
}

/// A writer under `fence` with no lease to check.
pub fn unguarded(fence: i64) -> FeedbackLaneWriter {
    FeedbackLaneWriter { fence, guard: None }
}

/// A writer that holds its lease throughout.
pub fn held() -> FeedbackLaneWriter {
    FeedbackLaneWriter {
        fence: 1,
        guard: Some(Rc::new(|write| write())),
    }
}

/// Write `next` over the lane as it stands, as the holder of `fence`.
pub async fn rewrite(lanes: &FeedbackLaneStore, next: FeedbackLane, fence: i64) {
    let stored = next.generation;
    let next = FeedbackLane {
        generation: stored + 1,
        fence,
        ..next
    };
    lanes.write(next, Some(stored), &unguarded(fence)).await.unwrap();
}

pub async fn take_lease(leases: &InMemoryLeaseStore, holder: &str, ttl_ms: i64) -> Lease {
    let request = LeaseRequest {
        resource: "feedback-dispatch:ws_1".to_owned(),
        holder: holder.to_owned(),
        ttl_ms: Some(ttl_ms),
        note: None,
    };
    let lease = leases.acquire(request).await.unwrap();
    assert_eq!(lease.holder, holder);
    lease
}

type Interruption = Box<dyn FnOnce() -> LocalBoxFuture<'static, ()>>;

/// Writes under a lease, and what happens right after one of them.
pub struct LeasedWrites {
    leases: Rc<InMemoryLeaseStore>,
    lease: Lease,
    after: RefCell<Option<(usize, Interruption)>>,
}

impl LeasedWrites {
    pub fn new(leases: &Rc<InMemoryLeaseStore>, lease: Lease) -> Rc<Self> {
        Rc::new(LeasedWrites {
            leases: leases.clone(),
            lease,
            after: RefCell::default(),
        })
    }

    /// Run `then` right after the `nth` guarded write from now, before the writer goes on.
    pub fn after(&self, nth: usize, then: impl FnOnce() -> LocalBoxFuture<'static, ()> + 'static) {
        *self.after.borrow_mut() = Some((nth, Box::new(then)));
    }

    pub fn writer(self: &Rc<Self>, fence: i64) -> FeedbackLaneWriter {
        let writes = self.clone();
        FeedbackLaneWriter {
            fence,
            guard: Some(Rc::new(move |write| {
                let writes = writes.clone();
                Box::pin(async move {
                    writes.leases.with_ownership(&writes.lease, write).await?;
                    let mut after = writes.after.take();
                    if let Some((left, _)) = &mut after {
                        *left -= 1;
                    }
                    match after {
                        Some((0, then)) => then().await,
                        waiting => writes.after.replace(waiting).map_or((), drop),
                    }
                    Ok(())
                })
            })),
        }
    }
}

/// Stored bindings, in a directory of their own.
pub struct StoredBindings {
    store: FileFeedbackBindingStore,
    _dir: TempDir,
}

impl Deref for StoredBindings {
    type Target = FileFeedbackBindingStore;

    fn deref(&self) -> &FileFeedbackBindingStore {
        &self.store
    }
}

#[async_trait(?Send)]
impl FeedbackBindings for StoredBindings {
    async fn get(&self, binding_id: &str) -> Result<Option<FeedbackBinding>> {
        self.store.get(binding_id).await
    }
}

impl StoredBindings {
    /// Pause or resume the binding, or change nothing but its revision.
    pub async fn set_state(&self, revision: i64, state: FeedbackBindingState) {
        self.edit(revision, move |binding| FeedbackBinding { state, ..binding })
            .await;
    }

    pub async fn edit(&self, revision: i64, change: impl FnOnce(FeedbackBinding) -> FeedbackBinding + 'static) {
        self.store.update("fb-1", revision, change).await.unwrap();
    }
}

/// `stored` as the current binding, at its revision.
pub async fn bindings_with(stored: FeedbackBinding) -> Rc<StoredBindings> {
    let dir = tempfile::tempdir().unwrap();
    let store = FileFeedbackBindingStore::for_config_dir(dir.path().to_str().unwrap());
    let (id, revision) = (stored.binding_id.clone(), stored.revision);
    let first = FeedbackBinding { revision: 1, ..stored };
    store.create(first).await.unwrap();
    for at in 1..revision {
        store.update(&id, at, |binding| binding).await.unwrap();
    }
    Rc::new(StoredBindings { store, _dir: dir })
}

/// An intake journal in memory, with one cursor per consumer.
#[derive(Default)]
pub struct FakeIntake {
    /// Shared when two workers read one journal.
    pub entries: Rc<RefCell<Vec<IntakeEntry>>>,
    pub cursors: RefCell<HashMap<String, i64>>,
}

impl FakeIntake {
    pub fn on(entries: Rc<RefCell<Vec<IntakeEntry>>>) -> Self {
        FakeIntake {
            entries,
            cursors: RefCell::default(),
        }
    }

    /// Journal one accepted review, and return its event id.
    pub fn add(&self, pr_number: i64) -> String {
        self.add_as(pr_number, |event| event)
    }

    pub fn add_as(&self, pr_number: i64, change: impl FnOnce(FeedbackEvent) -> FeedbackEvent) -> String {
        let mut entries = self.entries.borrow_mut();
        let seq = entries.len() as i64;
        let mut event = change(review_event(pr_number, 900_001 + seq));
        event.observation_seq = seq;
        let event_id = event.event_id.clone();
        entries.push(IntakeEntry { seq, event });
        event_id
    }

    /// `ids` as a batch names them.
    pub fn batch_events(&self, ids: &[String]) -> Vec<FeedbackBatchEvent> {
        let entries = self.entries.borrow();
        let named = |id: &String| {
            let IntakeEntry { event, .. } = entries.iter().find(|entry| entry.event.event_id == *id).unwrap();
            FeedbackBatchEvent {
                event_id: id.clone(),
                kind: event.kind,
                native_id: event.native_id,
                content_digest: event.content_digest.clone(),
            }
        };
        ids.iter().map(named).collect()
    }
}

#[async_trait(?Send)]
impl FeedbackIntakeSource for FakeIntake {
    async fn pending(&self, _repository_id: i64, consumer: &str) -> Result<Vec<IntakeEntry>> {
        let after = self.cursors.borrow().get(consumer).copied().unwrap_or(-1);
        let entries = self.entries.borrow();
        Ok(entries.iter().filter(|entry| entry.seq > after).cloned().collect())
    }

    async fn advance(&self, _repository_id: i64, consumer: &str, seq: i64) -> Result<()> {
        self.cursors.borrow_mut().insert(consumer.to_owned(), seq);
        Ok(())
    }
}

/// The daemon around a batcher.
pub struct BatcherHost {
    pub intake: Rc<FakeIntake>,
    pub head: RefCell<String>,
    /// The provider's answer, when it is not that everything pending is still current.
    pub revalidation: RefCell<Option<FeedbackRevalidation>>,
    pub profile_current: Cell<bool>,
    pub suspended: RefCell<Vec<FeedbackReasonCode>>,
    /// Holds each worker's revalidation until the other's.
    pub meet: RefCell<Option<Rc<Barrier>>>,
}

impl BatcherHost {
    pub fn new(intake: Rc<FakeIntake>) -> Rc<Self> {
        Rc::new(BatcherHost {
            intake,
            head: RefCell::new(SHA_A.to_owned()),
            revalidation: RefCell::default(),
            profile_current: Cell::new(true),
            suspended: RefCell::default(),
            meet: RefCell::default(),
        })
    }
}

#[async_trait(?Send)]
impl FeedbackBatcherHost for BatcherHost {
    async fn revalidate(
        &self,
        _binding: &FeedbackBinding,
        _key: &FeedbackLaneKey,
        pending: &[String],
    ) -> Result<FeedbackRevalidation> {
        let meet = self.meet.borrow().clone();
        if let Some(meet) = meet {
            meet.wait().await;
        }
        let answer = self.revalidation.borrow().clone();
        Ok(answer.unwrap_or_else(|| FeedbackRevalidation::Eligible {
            head_sha: self.head.borrow().clone(),
            events: self.intake.batch_events(pending),
        }))
    }

    async fn profile_current(&self, _binding: &FeedbackBinding) -> Result<bool> {
        Ok(self.profile_current.get())
    }

    async fn suspend(&self, _binding: &FeedbackBinding, reason: FeedbackReasonCode) -> Result<()> {
        self.suspended.borrow_mut().push(reason);
        Ok(())
    }
}

/// A batcher on `lanes` with nothing to take in, and its host.
pub async fn sealing_batcher(
    lanes: &Rc<FeedbackLaneStore>,
    clock: &FakeClock,
    stored: FeedbackBinding,
) -> (FeedbackBatcher, Rc<BatcherHost>) {
    let intake = Rc::new(FakeIntake::default());
    let host = BatcherHost::new(intake.clone());
    let batcher = FeedbackBatcher::new(FeedbackBatcherDeps {
        lanes: lanes.clone(),
        intake,
        bindings: bindings_with(stored).await,
        clock: Rc::new(clock.clone()) as Rc<dyn Clock>,
        writer: held(),
        host: host.clone(),
    });
    (batcher, host)
}

pub struct Claim {
    pub command: FeedbackDispatchIntentCommand,
    pub answer: FeedbackAdmissionAnswer,
}

/// In-process admission as the retry claims behave: one admission per key, the same command
/// replays it, another command under the key is `RETRY_CONFLICT`.
#[derive(Default)]
pub struct FakeAdmission {
    pub claims: RefCell<HashMap<String, Claim>>,
    pub runs: RefCell<Vec<String>>,
    pub calls: RefCell<Vec<FeedbackDispatchIntent>>,
    /// Fail after admitting, as a lost response.
    pub lose_next: Cell<bool>,
    pub next: RefCell<Option<FeedbackAdmissionAnswer>>,
    pub lookups: Cell<usize>,
}

pub fn accepted(n: usize) -> FeedbackAdmissionAnswer {
    FeedbackAdmissionAnswer::Accepted {
        operation_id: format!("op_{n}"),
        admission_id: format!("adm_{n}"),
        run_id: format!("run_{n}"),
    }
}

/// A final refusal that names no admission.
pub fn refused(reason: FeedbackAdmissionRefusal) -> FeedbackAdmissionAnswer {
    FeedbackAdmissionAnswer::Refused {
        reason,
        operation_id: None,
        admission_id: None,
    }
}

impl FakeAdmission {
    fn lookup(&self, intent: &FeedbackDispatchIntent) -> Option<FeedbackAdmissionAnswer> {
        self.lookups.set(self.lookups.get() + 1);
        let claims = self.claims.borrow();
        claims.get(&intent.idempotency_key).map(|claim| claim.answer.clone())
    }

    fn admit(&self, intent: &FeedbackDispatchIntent) -> Result<FeedbackAdmissionAnswer> {
        self.calls.borrow_mut().push(intent.clone());
        let mut claims = self.claims.borrow_mut();
        if let Some(claimed) = claims.get(&intent.idempotency_key) {
            return Ok(if claimed.command == intent.command {
                claimed.answer.clone()
            } else {
                refused(FeedbackAdmissionRefusal::RetryConflict)
            });
        }
        let answer = self.next.take().unwrap_or_else(|| {
            let n = claims.len() + 1;
            self.runs.borrow_mut().push(format!("run_{n}"));
            accepted(n)
        });
        if answer != refused(FeedbackAdmissionRefusal::PrincipalRevoked) {
            let claim = Claim {
                command: intent.command.clone(),
                answer: answer.clone(),
            };
            claims.insert(intent.idempotency_key.clone(), claim);
        }
        if self.lose_next.take() {
            return Err(OrreryError::plain("connection lost"));
        }
        Ok(answer)
    }
}

/// The daemon around a dispatcher.
pub struct DispatcherHost {
    pub lanes: Rc<FeedbackLaneStore>,
    pub admission: Rc<FakeAdmission>,
    pub pr: RefCell<FeedbackPullRequestNow>,
    pub principal_current: Cell<bool>,
    pub profile_current: Cell<bool>,
    pub revision: RefCell<Option<String>>,
    pub suspended: RefCell<Vec<FeedbackReasonCode>>,
    /// Every admission call fails before it reaches admission.
    pub unreachable: Cell<bool>,
    /// What was stored when admission was asked.
    pub stored_first: RefCell<Option<(FeedbackDispatchIntent, FeedbackLane)>>,
    /// Admission checks its boundary, the profile changes, and it checks again: the boundary, and
    /// the second answer.
    pub changes_during: Cell<bool>,
    pub boundary: RefCell<Option<((String, i64), OrreryError)>>,
    /// Holds each dispatcher's gate until the other's.
    pub meet: RefCell<Option<Rc<Barrier>>>,
}

pub fn eligible(head_sha: &str) -> FeedbackPullRequestNow {
    FeedbackPullRequestNow::Eligible {
        head_sha: head_sha.to_owned(),
        head_branch: "feature/x".to_owned(),
    }
}

impl DispatcherHost {
    pub fn new(lanes: &Rc<FeedbackLaneStore>) -> Self {
        DispatcherHost {
            lanes: lanes.clone(),
            admission: Rc::default(),
            pr: RefCell::new(eligible(SHA_A)),
            principal_current: Cell::new(true),
            profile_current: Cell::new(true),
            revision: RefCell::new(Some("rev-1".to_owned())),
            suspended: RefCell::default(),
            unreachable: Cell::default(),
            stored_first: RefCell::default(),
            changes_during: Cell::default(),
            boundary: RefCell::default(),
            meet: RefCell::default(),
        }
    }
}

#[async_trait(?Send)]
impl FeedbackDispatcherHost for DispatcherHost {
    async fn pull_request(&self, _binding: &FeedbackBinding, _key: &FeedbackLaneKey) -> Result<FeedbackPullRequestNow> {
        let meet = self.meet.borrow().clone();
        if let Some(meet) = meet {
            meet.wait().await;
        }
        Ok(self.pr.borrow().clone())
    }

    async fn principal_current(&self, _binding: &FeedbackBinding) -> Result<bool> {
        Ok(self.principal_current.get())
    }

    async fn profile_current(&self, _binding: &FeedbackBinding) -> Result<bool> {
        Ok(self.profile_current.get())
    }

    async fn workflow_revision(&self, _binding: &FeedbackBinding) -> Result<Option<String>> {
        Ok(self.revision.borrow().clone())
    }

    async fn suspend(&self, _binding: &FeedbackBinding, reason: FeedbackReasonCode) -> Result<()> {
        self.suspended.borrow_mut().push(reason);
        Ok(())
    }

    async fn lookup(
        &self,
        _binding: &FeedbackBinding,
        intent: &FeedbackDispatchIntent,
    ) -> Result<Option<FeedbackAdmissionAnswer>> {
        Ok(self.admission.lookup(intent))
    }

    async fn admit(
        &self,
        _binding: &FeedbackBinding,
        intent: &FeedbackDispatchIntent,
        boundary: FeedbackDispatchBoundary,
    ) -> Result<FeedbackAdmissionAnswer> {
        if self.unreachable.get() {
            return Err(OrreryError::plain("connection lost before the call"));
        }
        if self.changes_during.get() {
            (boundary.check)().await?;
            self.profile_current.set(false);
            let refusal = (boundary.check)().await.unwrap_err();
            let expected = (boundary.binding_id, boundary.revision);
            *self.boundary.borrow_mut() = Some((expected, refusal));
            return Ok(FeedbackAdmissionAnswer::Pending { operation_id: None });
        }
        let stored = self.lanes.get_intent(&intent.batch_id).await?;
        let lane = self.lanes.get(&intent.lane).await?;
        *self.stored_first.borrow_mut() = stored.zip(lane);
        self.admission.admit(intent)
    }
}

/// A dispatcher on `host`'s lanes.
pub fn dispatcher(
    host: &Rc<DispatcherHost>,
    clock: &FakeClock,
    bindings: &Rc<StoredBindings>,
    writer: FeedbackLaneWriter,
) -> FeedbackDispatcher {
    FeedbackDispatcher::new(FeedbackDispatcherDeps {
        lanes: host.lanes.clone(),
        clock: Rc::new(clock.clone()),
        writer,
        bindings: bindings.clone(),
        host: host.clone(),
    })
}
