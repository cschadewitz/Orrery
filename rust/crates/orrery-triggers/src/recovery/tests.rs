//! packages/engine/test/feedback-recovery.test.ts: bounded, receipts looked up under the stored key
//! and never a second run, the lane occupied while the answer is not known, disable races fenced,
//! and an interrupted run ending its batch. (The daemon sweeps from the pipeline's cycle; nothing
//! starts `startFeedbackRecovery`, so it is not here.)

use std::cell::Cell;

use orrery_base::{ErrorCode, FakeClock, OrreryError};
use orrery_model::{
    FeedbackBatchEvent, FeedbackDispatchIntentCommand, FeedbackDispatchIntentCommandVars,
    FeedbackDispatchIntentReceipt, FeedbackEventKind,
};
use orrery_store::{
    DocumentPage, DocumentQuery, DocumentStore, InMemoryDocumentStore, StoredFeedbackLane, VersionedDocument,
    VersionedDocumentStore,
};
use pretty_assertions::assert_eq;

use super::*;
use crate::batcher::{FeedbackRevalidation, FeedbackSealOutcome};
use crate::dispatcher::{FeedbackDispatchOutcome, feedback_idempotency_key};
use crate::testing::intake::{SHA_A, SHA_C};
use crate::testing::lanes::{
    AT, DispatcherHost, accepted, batch_for, binding, bindings_with, clock_at, digest, disabled, dispatcher, held,
    key_of, lane_with, memory_lanes, refused, rewrite, sealing_batcher, unguarded,
};

use FeedbackLaneState::{Accumulating, Dispatched, Held, Publishing, Running, Uncertain};
use FeedbackReasonCode::{AdmissionUncertain, RunInterrupted};

fn intent_for(batch: &FeedbackBatch) -> FeedbackDispatchIntent {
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

/// How often each question was asked.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Asked {
    inspect: usize,
    fence: usize,
    run_state: usize,
}

struct Host {
    lanes: Rc<FeedbackLaneStore>,
    binding: RefCell<Option<FeedbackBinding>>,
    inspect: RefCell<Result<Option<FeedbackAdmissionAnswer>>>,
    fence: RefCell<Option<FeedbackAdmissionAnswer>>,
    run: RefCell<Result<FeedbackRunState>>,
    /// The one pull request whose run ended, whatever `run` says.
    ended: Cell<Option<i64>>,
    /// Another writer moves the lane while its run is read.
    overtaken: Cell<bool>,
    asked: Cell<Asked>,
}

impl Host {
    fn asks(&self, ask: impl FnOnce(&mut Asked)) {
        let mut asked = self.asked.get();
        ask(&mut asked);
        self.asked.set(asked);
    }
}

#[async_trait(?Send)]
impl FeedbackRecoveryHost for Host {
    async fn binding(&self, _key: &FeedbackLaneKey) -> Result<Option<FeedbackBinding>> {
        Ok(self.binding.borrow().clone())
    }

    async fn inspect(
        &self,
        _binding: &FeedbackBinding,
        _intent: &FeedbackDispatchIntent,
    ) -> Result<Option<FeedbackAdmissionAnswer>> {
        self.asks(|asked| asked.inspect += 1);
        self.inspect.borrow().clone()
    }

    async fn fence(
        &self,
        _binding: &FeedbackBinding,
        _intent: &FeedbackDispatchIntent,
    ) -> Result<Option<FeedbackAdmissionAnswer>> {
        self.asks(|asked| asked.fence += 1);
        Ok(self.fence.borrow().clone())
    }

    async fn run_state(&self, _binding: &FeedbackBinding, intent: &FeedbackDispatchIntent) -> Result<FeedbackRunState> {
        self.asks(|asked| asked.run_state += 1);
        if self.overtaken.get() {
            let lane = self.lanes.get(&intent.lane).await?.unwrap();
            rewrite(&self.lanes, lane, 2).await;
        }
        if self.ended.get() == Some(intent.lane.pr_number) {
            return Ok(FeedbackRunState::Ended);
        }
        self.run.borrow().clone()
    }
}

struct World {
    sweep: FeedbackRecoverySweep,
    lanes: Rc<FeedbackLaneStore>,
    clock: FakeClock,
    host: Rc<Host>,
}

impl World {
    fn new() -> Self {
        World::reading(FEEDBACK_RECOVERY_LIMIT, memory_lanes())
    }

    fn reading(limit: i64, lanes: Rc<FeedbackLaneStore>) -> Self {
        let clock = clock_at("2026-12-10T12:10:00Z");
        let host = Rc::new(Host {
            lanes: lanes.clone(),
            binding: RefCell::new(Some(binding())),
            inspect: RefCell::new(Ok(None)),
            fence: RefCell::default(),
            run: RefCell::new(Ok(FeedbackRunState::Active)),
            ended: Cell::default(),
            overtaken: Cell::default(),
            asked: Cell::default(),
        });
        let sweep = FeedbackRecoverySweep::new(FeedbackRecoveryDeps {
            lanes: lanes.clone(),
            clock: Rc::new(clock.clone()),
            writer: unguarded(1),
            limit,
            host: host.clone(),
        });
        World {
            sweep,
            lanes,
            clock,
            host,
        }
    }

    /// A lane in `state` with its batch and intent stored, and the receipt when there is one.
    async fn lane(
        &self,
        pr_number: i64,
        state: FeedbackLaneState,
        reason: Option<FeedbackReasonCode>,
        receipt: Option<FeedbackDispatchIntentReceipt>,
    ) -> FeedbackBatch {
        let (lanes, writer) = (&self.lanes, unguarded(1));
        let batch = batch_for(&key_of(pr_number));
        lanes.put_batch(batch.clone(), &writer).await.unwrap();
        lanes.put_intent(intent_for(&batch), &writer).await.unwrap();
        if let Some(receipt) = receipt {
            lanes.record_receipt(&batch.batch_id, receipt, &writer).await.unwrap();
        }
        let lane = FeedbackLane {
            reason,
            ..lane_with(&batch, state)
        };
        lanes.write(lane, None, &writer).await.unwrap();
        batch
    }

    async fn uncertain(&self, pr_number: i64) -> FeedbackBatch {
        self.lane(pr_number, Uncertain, Some(AdmissionUncertain), None).await
    }

    async fn running(&self, pr_number: i64) -> FeedbackBatch {
        let receipt = receipt(Some(&format!("run_{pr_number}")));
        self.lane(pr_number, Running, None, Some(receipt)).await
    }

    async fn sweep(&self) -> Vec<(i64, FeedbackRecovered)> {
        let outcomes = self.sweep.sweep().await.unwrap();
        let read = |outcome: FeedbackRecoveryOutcome| (outcome.key.pr_number, outcome.kind);
        outcomes.into_iter().map(read).collect()
    }

    async fn stored(&self, pr_number: i64) -> FeedbackLane {
        self.lanes.get(&key_of(pr_number)).await.unwrap().unwrap()
    }

    async fn standing(&self, pr_number: i64) -> (FeedbackLaneState, Option<FeedbackReasonCode>) {
        let lane = self.stored(pr_number).await;
        (lane.state, lane.reason)
    }

    async fn receipt(&self, batch: &FeedbackBatch) -> FeedbackDispatchIntentReceipt {
        let intent = self.lanes.get_intent(&batch.batch_id).await.unwrap();
        intent.unwrap().receipt.unwrap()
    }

    fn inspected(&self, answer: FeedbackAdmissionAnswer) {
        *self.host.inspect.borrow_mut() = Ok(Some(answer));
    }
}

fn receipt(run_id: Option<&str>) -> FeedbackDispatchIntentReceipt {
    FeedbackDispatchIntentReceipt {
        operation_id: "op_1".to_owned(),
        admission_id: run_id.map(|_| "adm_1".to_owned()),
        run_id: run_id.map(str::to_owned),
    }
}

#[tokio::test(flavor = "local")]
async fn records_an_accepted_admissions_receipt_and_runs_the_lane() {
    let w = World::new();
    let batch = w.uncertain(42).await;
    w.inspected(accepted(1));
    assert_eq!(w.sweep().await, [(42, FeedbackRecovered::Running)]);
    assert_eq!(w.standing(42).await, (Running, None));
    assert_eq!(w.stored(42).await.active_batch_id.as_ref(), Some(&batch.batch_id));
    assert_eq!(w.receipt(&batch).await, receipt(Some("run_1")));
}

#[tokio::test(flavor = "local")]
async fn sends_a_lane_with_nothing_under_its_key_back_to_the_dispatcher_which_asks_with_the_same_intent() {
    let w = World::new();
    let batch = w.uncertain(42).await;
    assert_eq!(w.sweep().await, [(42, FeedbackRecovered::Redispatch)]);
    assert_eq!(w.standing(42).await, (Dispatched, None));
    let host = Rc::new(DispatcherHost::new(&w.lanes));
    let dispatcher = dispatcher(&host, &w.clock, &bindings_with(binding()).await, held());
    let running = FeedbackDispatchOutcome::Running {
        batch_id: batch.batch_id.clone(),
        operation_id: "op_1".to_owned(),
        run_id: "run_1".to_owned(),
    };
    assert_eq!(dispatcher.dispatch(&binding(), &key_of(42)).await.unwrap(), running);
    assert_eq!(*host.admission.calls.borrow(), [intent_for(&batch)]);
}

#[tokio::test(flavor = "local")]
async fn leaves_a_dispatched_lane_of_an_enabled_binding_to_the_dispatcher() {
    let w = World::new();
    w.lane(42, Dispatched, None, None).await;
    assert_eq!(w.sweep().await, [(42, FeedbackRecovered::Unchanged)]);
    assert_eq!(w.host.asked.get(), Asked::default());
}

#[tokio::test(flavor = "local")]
async fn keeps_the_lane_occupied_and_uncertain_while_the_answer_is_not_known() {
    let still = [(42, FeedbackRecovered::Uncertain(AdmissionUncertain))];
    let operation_id = || "op_1".to_owned();
    for answer in [
        FeedbackAdmissionAnswer::Pending {
            operation_id: Some(operation_id()),
        },
        FeedbackAdmissionAnswer::Reconcile {
            operation_id: operation_id(),
            admission_id: "adm_1".to_owned(),
            run_id: None,
        },
    ] {
        let w = World::new();
        let revoked = Some(FeedbackReasonCode::PrincipalRevoked);
        let batch = w.lane(42, Uncertain, revoked, None).await;
        w.inspected(answer);
        assert_eq!(w.sweep().await, still);
        assert_eq!(w.standing(42).await, (Uncertain, Some(AdmissionUncertain)));
        assert_eq!(w.stored(42).await.active_batch_id.as_ref(), Some(&batch.batch_id));
        assert_eq!(w.receipt(&batch).await.operation_id, "op_1");
    }
    let w = World::new();
    w.uncertain(42).await;
    *w.host.inspect.borrow_mut() = Err(OrreryError::plain("unreadable"));
    assert_eq!(w.sweep().await, still);
    // Unchanged when already so: the lane is not rewritten every sweep.
    assert_eq!(w.stored(42).await.generation, 0);
}

#[tokio::test(flavor = "local")]
async fn ends_or_holds_the_batch_on_a_final_refusal() {
    let w = World::new();
    w.uncertain(42).await;
    w.inspected(refused(FeedbackAdmissionRefusal::HeadMoved));
    assert_eq!(w.sweep().await, [(42, FeedbackRecovered::Superseded)]);
    let lane = w.stored(42).await;
    assert_eq!(lane.state, Accumulating);
    assert_eq!(lane.pending, ["fev_42"]);

    let w = World::new();
    let batch = w.uncertain(43).await;
    w.inspected(refused(FeedbackAdmissionRefusal::RetryConflict));
    let conflict = FeedbackReasonCode::RetryConflict;
    assert_eq!(w.sweep().await, [(43, FeedbackRecovered::Held(conflict))]);
    assert_eq!(w.standing(43).await, (Held, Some(conflict)));
    assert_eq!(w.stored(43).await.active_batch_id, Some(batch.batch_id));
}

#[tokio::test(flavor = "local")]
async fn leaves_a_lane_without_a_binding_as_it_is() {
    let w = World::new();
    w.uncertain(42).await;
    *w.host.binding.borrow_mut() = None;
    assert_eq!(w.sweep().await, [(42, FeedbackRecovered::Unchanged)]);
    assert_eq!(w.host.asked.get(), Asked::default());
}

#[tokio::test(flavor = "local")]
async fn fences_a_disabled_bindings_key_and_returns_the_batchs_events() {
    let w = World::new();
    w.lane(42, Dispatched, None, None).await;
    *w.host.binding.borrow_mut() = Some(disabled());
    assert_eq!(w.sweep().await, [(42, FeedbackRecovered::Superseded)]);
    let fenced = Asked {
        fence: 1,
        ..Asked::default()
    };
    assert_eq!(w.host.asked.get(), fenced);
    let lane = w.stored(42).await;
    assert_eq!(lane.state, Accumulating);
    assert_eq!(lane.pending, ["fev_42"]);
    // A disabled binding seals nothing.
    let (batcher, _host) = sealing_batcher(&w.lanes, &w.clock, disabled()).await;
    w.clock.advance(10 * 60_000);
    let outcome = batcher.seal(&disabled(), &key_of(42)).await.unwrap();
    assert_eq!(outcome, FeedbackSealOutcome::Waiting);
}

#[tokio::test(flavor = "local")]
async fn lets_an_admission_that_won_the_race_run_on() {
    let w = World::new();
    w.uncertain(42).await;
    *w.host.binding.borrow_mut() = Some(disabled());
    *w.host.fence.borrow_mut() = Some(accepted(1));
    assert_eq!(w.sweep().await, [(42, FeedbackRecovered::Running)]);
}

#[tokio::test(flavor = "local")]
async fn moves_a_lane_whose_run_ended_to_publishing_and_leaves_an_active_or_unreadable_one() {
    for (run, kind, state) in [
        (FeedbackRunState::Ended, FeedbackRecovered::Publishing, Publishing),
        (FeedbackRunState::Active, FeedbackRecovered::Unchanged, Running),
        (FeedbackRunState::Unknown, FeedbackRecovered::Unchanged, Running),
    ] {
        let w = World::new();
        w.running(42).await;
        *w.host.run.borrow_mut() = Ok(run);
        assert_eq!(w.sweep().await, [(42, kind)]);
        assert_eq!(w.stored(42).await.state, state);
    }
}

#[tokio::test(flavor = "local")]
async fn ends_the_batch_of_an_interrupted_run_so_the_next_seals_from_the_current_head() {
    let w = World::new();
    w.running(42).await;
    *w.host.run.borrow_mut() = Ok(FeedbackRunState::Interrupted);
    assert_eq!(w.sweep().await, [(42, FeedbackRecovered::Ended(RunInterrupted))]);
    // Nothing was published: the round is given back, the day's batch is not (#2327).
    assert_eq!(w.standing(42).await, (Held, Some(RunInterrupted)));
    let ended = w.stored(42).await;
    assert_eq!((ended.rounds, ended.quota.batches), (0, 1));
    assert_eq!(ended.active_batch_id, None);
    // New feedback seals against the head as it is now.
    let (batcher, host) = sealing_batcher(&w.lanes, &w.clock, binding()).await;
    *host.revalidation.borrow_mut() = Some(FeedbackRevalidation::Eligible {
        head_sha: SHA_C.to_owned(),
        events: vec![FeedbackBatchEvent {
            event_id: "fev_9".to_owned(),
            kind: FeedbackEventKind::Review,
            native_id: 9,
            content_digest: digest("f"),
        }],
    });
    let pending = FeedbackLane {
        pending: vec!["fev_9".to_owned()],
        pending_first_at: Some(AT.to_owned()),
        pending_last_at: Some(AT.to_owned()),
        ..ended
    };
    rewrite(&w.lanes, pending, 1).await;
    let outcome = batcher.seal(&binding(), &key_of(42)).await.unwrap();
    let FeedbackSealOutcome::Sealed(batch) = outcome else {
        panic!("expected a sealed batch, got {outcome:?}");
    };
    assert_eq!((batch.head_sha.as_str(), batch.sequence), (SHA_C, 2));
}

#[tokio::test(flavor = "local")]
async fn does_not_rule_on_a_running_lane_whose_receipt_names_no_run() {
    let w = World::new();
    w.lane(42, Running, None, Some(receipt(None))).await;
    assert_eq!(
        w.sweep().await,
        [(42, FeedbackRecovered::Uncertain(AdmissionUncertain))]
    );
    assert_eq!(w.host.asked.get().run_state, 0);
}

/// Lanes that note each page asked for.
struct Paged {
    lanes: InMemoryDocumentStore<StoredFeedbackLane>,
    pages: Rc<RefCell<Vec<(Option<i64>, Option<String>)>>>,
}

#[async_trait(?Send)]
impl DocumentStore<StoredFeedbackLane> for Paged {
    async fn get(&self, id: &str) -> Result<Option<StoredFeedbackLane>> {
        self.lanes.get(id).await
    }

    async fn put(&self, doc: StoredFeedbackLane) -> Result<()> {
        self.lanes.put(doc).await
    }

    async fn put_many(&self, docs: Vec<StoredFeedbackLane>) -> Result<()> {
        self.lanes.put_many(docs).await
    }

    async fn delete(&self, id: &str) -> Result<()> {
        self.lanes.delete(id).await
    }

    async fn list(&self) -> Result<Vec<StoredFeedbackLane>> {
        self.lanes.list().await
    }
}

type Written = orrery_store::ConditionalWriteResult<StoredFeedbackLane>;

#[async_trait(?Send)]
impl VersionedDocumentStore<StoredFeedbackLane> for Paged {
    async fn get_versioned(&self, id: &str) -> Result<Option<VersionedDocument<StoredFeedbackLane>>> {
        self.lanes.get_versioned(id).await
    }

    async fn put_if_version(&self, doc: StoredFeedbackLane, expected: Option<&str>) -> Result<Written> {
        self.lanes.put_if_version(doc, expected).await
    }

    async fn delete_if_version(&self, id: &str, expected: &str) -> Result<Written> {
        self.lanes.delete_if_version(id, expected).await
    }

    async fn query(&self, query: DocumentQuery) -> Result<DocumentPage<StoredFeedbackLane>> {
        self.pages.borrow_mut().push((query.limit, query.after.clone()));
        self.lanes.query(query).await
    }
}

#[tokio::test(flavor = "local")]
async fn reads_one_bounded_page_per_sweep_and_reaches_lanes_behind_an_unchanged_page() {
    let pages = Rc::<RefCell<Vec<_>>>::default();
    let paged = Paged {
        lanes: InMemoryDocumentStore::new(),
        pages: pages.clone(),
    };
    let lanes = FeedbackLaneStore::new(
        Rc::new(paged),
        Rc::new(InMemoryDocumentStore::new()),
        Some(Rc::new(InMemoryDocumentStore::new())),
    );
    let w = World::reading(2, Rc::new(lanes));
    for pr_number in 41..=45 {
        w.running(pr_number).await;
    }
    // The first page's runs stay active forever; the run at 44 ended.
    w.host.ended.set(Some(44));
    let first = [(41, FeedbackRecovered::Unchanged), (42, FeedbackRecovered::Unchanged)];
    assert_eq!(w.sweep().await, first);
    // Unchanged lanes are not written to move the sweep along.
    let unchanged = w.stored(41).await;
    assert_eq!((unchanged.generation, unchanged.state), (0, Running));
    let second = [(43, FeedbackRecovered::Unchanged), (44, FeedbackRecovered::Publishing)];
    assert_eq!(w.sweep().await, second);
    assert_eq!(w.stored(44).await.state, Publishing);
    assert_eq!(w.sweep().await, [(45, FeedbackRecovered::Unchanged)]);
    // After the last page, the next sweep starts over.
    assert_eq!(w.sweep().await, first);
    let read = pages.borrow();
    let after = [None, Some("lane:ws_1:7001:42"), Some("lane:ws_1:7001:44"), None];
    assert_eq!(*read, after.map(|after| (Some(2), after.map(str::to_owned))));
}

#[tokio::test(flavor = "local")]
async fn counts_lanes_that_need_no_recovery_against_the_page() {
    let w = World::reading(3, memory_lanes());
    // Lanes 41-43 are past recovery (publishing); 44 is uncertain behind them.
    for pr_number in 41..=43 {
        w.lane(pr_number, Publishing, None, None).await;
    }
    w.uncertain(44).await;
    w.inspected(accepted(1));
    assert_eq!(w.sweep().await, []);
    assert_eq!(w.host.asked.get(), Asked::default());
    assert_eq!(w.sweep().await, [(44, FeedbackRecovered::Running)]);
}

#[tokio::test(flavor = "local")]
async fn skips_a_lane_another_writer_moved() {
    let w = World::new();
    w.running(42).await;
    *w.host.run.borrow_mut() = Ok(FeedbackRunState::Ended);
    w.host.overtaken.set(true);
    assert_eq!(w.sweep().await, [(42, FeedbackRecovered::Skipped)]);
    let lane = w.stored(42).await;
    assert_eq!((lane.state, lane.fence), (Running, 2));
}

#[tokio::test(flavor = "local")]
async fn does_not_swallow_other_errors() {
    let w = World::new();
    w.running(42).await;
    *w.host.run.borrow_mut() = Err(OrreryError::new(ErrorCode::StoreWrite, "disk"));
    assert_eq!(w.sweep.sweep().await.unwrap_err().message(), "disk");
}
