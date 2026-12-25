//! packages/engine/test/feedback-batcher.test.ts: intake into lanes, the debounce, quotas,
//! revalidation, immutable sealing and supersede, all on an injected clock; and two workers on one
//! store, where only the current fence can write.

use std::cell::Cell;

use orrery_base::FakeClock;
use orrery_model::{FeedbackActor, FeedbackActorType, FeedbackEvent};
use orrery_store::InMemoryLeaseStore;
use pretty_assertions::assert_eq;
use tokio::sync::Barrier;

use super::*;
use crate::testing::intake::{SHA_A, SHA_C};
use crate::testing::lanes::{
    BatcherHost, FakeIntake, LeasedWrites, SECOND, StoredBindings, binding, bindings_with, clock_at, digest, disabled,
    file_lanes, key_of, memory_lanes, rewrite, take_lease, unguarded,
};

const DAY: i64 = 24 * 3600 * SECOND;

/// One worker: its batcher, and everything around it.
struct Worker {
    batcher: FeedbackBatcher,
    deps: FeedbackBatcherDeps,
    lanes: Rc<FeedbackLaneStore>,
    clock: FakeClock,
    intake: Rc<FakeIntake>,
    host: Rc<BatcherHost>,
    bindings: Rc<StoredBindings>,
    writes: Rc<LeasedWrites>,
}

impl Worker {
    async fn new() -> Self {
        Worker::on(memory_lanes(), 1, Rc::default()).await
    }

    /// A worker with a clock and a lease store of its own.
    async fn on(lanes: Rc<FeedbackLaneStore>, fence: i64, intake: Rc<FakeIntake>) -> Self {
        let clock = clock_at("2026-12-10T12:00:00Z");
        let leases = Rc::new(InMemoryLeaseStore::new(Rc::new(clock.clone())));
        Worker::leased(lanes, fence, intake, clock, &leases, "worker", DAY).await
    }

    async fn leased(
        lanes: Rc<FeedbackLaneStore>,
        fence: i64,
        intake: Rc<FakeIntake>,
        clock: FakeClock,
        leases: &Rc<InMemoryLeaseStore>,
        holder: &str,
        ttl_ms: i64,
    ) -> Self {
        let bindings = bindings_with(binding()).await;
        let writes = LeasedWrites::new(leases, take_lease(leases, holder, ttl_ms).await);
        let host = BatcherHost::new(intake.clone());
        let deps = FeedbackBatcherDeps {
            lanes: lanes.clone(),
            intake: intake.clone(),
            bindings: bindings.clone(),
            clock: Rc::new(clock.clone()),
            writer: writes.writer(fence),
            host: host.clone(),
        };
        Worker {
            batcher: FeedbackBatcher::new(deps.clone()),
            deps,
            lanes,
            clock,
            intake,
            host,
            bindings,
            writes,
        }
    }

    async fn lane(&self, pr_number: i64) -> FeedbackLane {
        self.lanes.get(&key_of(pr_number)).await.unwrap().unwrap()
    }

    async fn intake(&self) -> Vec<FeedbackLaneKey> {
        self.batcher.intake(&binding()).await.unwrap()
    }

    async fn pass_for(&self, binding: &FeedbackBinding) -> Vec<FeedbackSealOutcome> {
        self.batcher.pass(binding).await.unwrap()
    }

    /// One pass over a repository with one lane.
    async fn pass(&self) -> FeedbackSealOutcome {
        let mut outcomes = self.pass_for(&binding()).await;
        assert_eq!(outcomes.len(), 1);
        outcomes.remove(0)
    }

    /// Take new feedback on `pr_number` in and wait out the debounce.
    async fn debounced(&self, pr_number: i64) -> String {
        let event_id = self.intake.add(pr_number);
        self.intake().await;
        self.clock.advance(60 * SECOND);
        event_id
    }

    /// End a sealed lane's batch: the lane is idle again.
    async fn finish(&self, lane: FeedbackLane) {
        assert_eq!(lane.state, FeedbackLaneState::Sealed);
        let idle = FeedbackLane {
            state: FeedbackLaneState::Idle,
            active_batch_id: None,
            ..lane
        };
        rewrite(&self.lanes, idle, 1).await;
    }

    fn cursor(&self) -> Option<i64> {
        self.cursor_of(&binding())
    }

    fn cursor_of(&self, binding: &FeedbackBinding) -> Option<i64> {
        let cursors = self.intake.cursors.borrow();
        cursors.get(&feedback_batcher_consumer(binding)).copied()
    }
}

fn sealed(outcome: FeedbackSealOutcome) -> FeedbackBatch {
    match outcome {
        FeedbackSealOutcome::Sealed(batch) => *batch,
        other => panic!("expected a sealed batch, got {other:?}"),
    }
}

use FeedbackSealOutcome::{Emptied, Held, Suspended, Waiting};

fn count_sealed(outcomes: &[FeedbackSealOutcome]) -> usize {
    let sealed = |outcome: &&FeedbackSealOutcome| matches!(outcome, FeedbackSealOutcome::Sealed(_));
    outcomes.iter().filter(sealed).count()
}

#[tokio::test(flavor = "local")]
async fn moves_accepted_events_into_their_lanes_once_and_the_cursor_after() {
    let w = Worker::new().await;
    let a = w.intake.add(42);
    let b = w.intake.add(42);
    w.intake.add_as(42, |event| FeedbackEvent {
        state: FeedbackEventState::Suppressed,
        reason: Some(FeedbackReasonCode::KindUnsupported),
        kind: FeedbackEventKind::IssueComment,
        review_state: None,
        ..event
    });
    let c = w.intake.add(43);
    assert_eq!(w.intake().await, [key_of(42), key_of(43)]);
    let lane = w.lane(42).await;
    assert_eq!(lane.state, FeedbackLaneState::Accumulating);
    assert_eq!(lane.pending, [a, b]);
    assert_eq!(w.lane(43).await.pending, [c]);
    assert_eq!(w.cursor(), Some(3));
    // A crash before the cursor moved replays into lanes that already hold the events.
    w.intake.cursors.borrow_mut().clear();
    w.intake().await;
    assert_eq!(w.lane(42).await, lane);
    assert_eq!(lane.generation, 0);
}

#[tokio::test(flavor = "local")]
async fn ignores_another_bindings_events() {
    let w = Worker::new().await;
    w.intake.add_as(42, |mut event| {
        event.source.binding_id = "fb-other".to_owned();
        event
    });
    assert_eq!(w.intake().await, []);
    assert_eq!(w.lanes.get(&key_of(42)).await.unwrap(), None);
}

#[tokio::test(flavor = "local")]
async fn waits_for_the_debounce_after_the_last_event_and_five_minutes_after_the_first() {
    let w = Worker::new().await;
    w.intake.add(42);
    assert_eq!(w.pass().await, Waiting);
    w.clock.advance(59 * SECOND);
    assert_eq!(w.pass().await, Waiting);
    w.clock.advance(SECOND);
    sealed(w.pass().await);

    // A steady trickle still seals at five minutes.
    let w = Worker::new().await;
    for _ in 0..10 {
        w.intake.add(42);
        assert_eq!(w.pass().await, Waiting);
        w.clock.advance(30 * SECOND);
    }
    sealed(w.pass().await);
}

#[tokio::test(flavor = "local")]
async fn seals_an_immutable_batch_against_the_head_it_revalidated_and_names_it_on_the_lane() {
    let w = Worker::new().await;
    let a = w.intake.add(42);
    let b = w.intake.add(42);
    w.pass().await;
    w.clock.advance(60 * SECOND);
    SHA_C.clone_into(&mut w.host.head.borrow_mut());
    let batch = sealed(w.pass().await);
    let expected = FeedbackBatch {
        batch_id: batch.batch_id.clone(),
        lane: key_of(42),
        sequence: 1,
        head_sha: SHA_C.to_owned(),
        binding_id: "fb-1".to_owned(),
        binding_revision: 4,
        profile_digest: digest("d"),
        rule_version: 1,
        events: w.intake.batch_events(&[a, b]),
        sealed_at: "2026-12-10T12:01:00.000Z".to_owned(),
    };
    assert_eq!(batch, expected);
    assert_eq!(w.lanes.get_batch(&batch.batch_id).await.unwrap(), Some(expected));
    let lane = FeedbackLane {
        key: key_of(42),
        generation: 1,
        fence: 1,
        state: FeedbackLaneState::Sealed,
        reason: None,
        active_batch_id: Some(batch.batch_id),
        last_sequence: 1,
        pending: vec![],
        pending_first_at: None,
        pending_last_at: None,
        rounds: 1,
        quota: FeedbackLaneQuota {
            day: "2026-12-10".to_owned(),
            batches: 1,
        },
        updated_at: "2026-12-10T12:01:00.000Z".to_owned(),
    };
    assert_eq!(w.lane(42).await, lane);
    // Feedback during the run goes to the next batch.
    let c = w.intake.add(42);
    w.pass().await;
    let during = w.lane(42).await;
    assert_eq!(during.state, FeedbackLaneState::Sealed);
    assert_eq!(during.pending, [c]);
}

#[tokio::test(flavor = "local")]
async fn empties_a_lane_whose_events_are_all_gone_at_the_provider() {
    let w = Worker::new().await;
    w.debounced(42).await;
    *w.host.revalidation.borrow_mut() = Some(FeedbackRevalidation::Eligible {
        head_sha: SHA_A.to_owned(),
        events: vec![],
    });
    assert_eq!(w.pass().await, Emptied);
    let lane = w.lane(42).await;
    assert_eq!(lane.state, FeedbackLaneState::Idle);
    assert_eq!(
        (lane.pending, lane.pending_first_at, lane.pending_last_at),
        (vec![], None, None)
    );
}

#[tokio::test(flavor = "local")]
async fn holds_a_lane_whose_pull_request_is_not_eligible_and_seals_once_it_is_again() {
    let w = Worker::new().await;
    let event_id = w.debounced(42).await;
    let draft = FeedbackReasonCode::PrDraft;
    *w.host.revalidation.borrow_mut() = Some(FeedbackRevalidation::Ineligible(draft));
    assert_eq!(w.pass().await, Held(draft));
    let lane = w.lane(42).await;
    assert_eq!((lane.state, lane.reason), (FeedbackLaneState::Held, Some(draft)));
    assert_eq!(lane.pending, [event_id]);
    // Held for the same reason again: the lane is not rewritten.
    assert_eq!(w.pass().await, Held(draft));
    assert_eq!(w.lane(42).await, lane);
    *w.host.revalidation.borrow_mut() = None;
    sealed(w.pass().await);
}

#[tokio::test(flavor = "local")]
async fn suspends_the_binding_instead_of_sealing_when_the_profile_changed() {
    let w = Worker::new().await;
    w.debounced(42).await;
    w.host.profile_current.set(false);
    assert_eq!(w.pass().await, Suspended);
    assert_eq!(*w.host.suspended.borrow(), [FeedbackReasonCode::ProfileChanged]);
    assert_eq!(w.lane(42).await.state, FeedbackLaneState::Accumulating);
}

#[tokio::test(flavor = "local")]
async fn does_nothing_for_a_binding_that_is_not_enabled() {
    let w = Worker::new().await;
    w.intake.add(42);
    assert_eq!(w.pass_for(&disabled()).await, []);
    assert_eq!(w.lanes.get(&key_of(42)).await.unwrap(), None);
}

/// An `APPROVED` review by this account, as the router leaves it.
fn approval(by: i64) -> impl FnOnce(FeedbackEvent) -> FeedbackEvent {
    move |event| FeedbackEvent {
        state: FeedbackEventState::Suppressed,
        reason: Some(FeedbackReasonCode::ReviewStateUnsupported),
        review_state: Some(FeedbackReviewState::Approved),
        actor: FeedbackActor {
            id: by,
            login: "x".to_owned(),
            r#type: FeedbackActorType::User,
        },
        ..event
    }
}

#[tokio::test(flavor = "local")]
async fn holds_a_lane_at_the_round_limit_until_an_enrolled_reviewer_approves() {
    let w = Worker::new().await;
    for _ in 0..3 {
        w.debounced(42).await;
        sealed(w.pass().await);
        w.finish(w.lane(42).await).await;
    }
    w.debounced(42).await;
    assert_eq!(w.pass().await, Held(FeedbackReasonCode::RoundLimit));
    let lane = w.lane(42).await;
    assert_eq!(lane.state, FeedbackLaneState::Held);
    assert_eq!((lane.reason, lane.rounds), (Some(FeedbackReasonCode::RoundLimit), 3));
    // An approval from someone else does nothing; from an enrolled reviewer it resets the rounds.
    w.intake.add_as(42, approval(1));
    w.intake().await;
    assert_eq!(w.lane(42).await.rounds, 3);
    w.intake.add_as(42, approval(5001));
    w.intake().await;
    let lane = w.lane(42).await;
    assert_eq!(
        (lane.state, lane.reason, lane.rounds),
        (FeedbackLaneState::Accumulating, None, 0)
    );
    sealed(w.pass().await);
}

#[tokio::test(flavor = "local")]
async fn holds_a_lane_at_six_batches_a_day_and_releases_it_the_next_day() {
    let w = Worker::new().await;
    let mut many = binding();
    many.limits.rounds = 100;
    for _ in 0..6 {
        w.debounced(42).await;
        assert_eq!(count_sealed(&w.pass_for(&many).await), 1);
        w.finish(w.lane(42).await).await;
    }
    w.debounced(42).await;
    assert_eq!(w.pass_for(&many).await, [Held(FeedbackReasonCode::DailyBatchLimit)]);
    w.clock.advance(DAY / 2);
    let batch = sealed(w.pass_for(&many).await.remove(0));
    assert_eq!(batch.sequence, 7);
    let next_day = FeedbackLaneQuota {
        day: "2026-12-11".to_owned(),
        batches: 1,
    };
    assert_eq!(w.lane(42).await.quota, next_day);
}

#[tokio::test(flavor = "local")]
async fn holds_a_third_pull_request_while_two_batches_are_active_in_the_repository() {
    let w = Worker::new().await;
    for pr_number in [41, 42, 43] {
        w.intake.add(pr_number);
    }
    w.pass_for(&binding()).await;
    w.clock.advance(60 * SECOND);
    let mut outcomes = w.pass_for(&binding()).await;
    assert_eq!(count_sealed(&outcomes), 2);
    outcomes.retain(|outcome| matches!(outcome, Held(_)));
    assert_eq!(outcomes, [Held(FeedbackReasonCode::RepositoryRunLimit)]);
    // One finishes; the held lane seals on the next pass.
    let mut lanes = w.lanes.list().await.unwrap().into_iter();
    let done = lanes.find(|lane| lane.state == FeedbackLaneState::Sealed).unwrap();
    w.finish(done).await;
    assert_eq!(count_sealed(&w.pass_for(&binding()).await), 1);
}

#[tokio::test(flavor = "local")]
async fn superseding_returns_the_events_ahead_of_newer_ones_and_does_not_count_the_round() {
    let w = Worker::new().await;
    let a = w.debounced(42).await;
    let batch = sealed(w.pass().await);
    let b = w.intake.add(42);
    w.intake().await;
    let lane = w.lane(42).await;
    let next = supersede_feedback_batch(&lane, &batch, &w.clock.iso_now()).unwrap();
    assert_eq!(next.state, FeedbackLaneState::Accumulating);
    assert_eq!(next.pending, [a, b]);
    assert_eq!((next.rounds, next.quota.batches), (0, 0));
    assert_eq!(next.active_batch_id, None);
    let running = FeedbackLane {
        state: FeedbackLaneState::Running,
        ..lane
    };
    let refused = supersede_feedback_batch(&running, &batch, &w.clock.iso_now()).unwrap_err();
    assert_eq!(
        refused.message(),
        "only the lane's batch that never ran can be superseded"
    );
}

#[tokio::test(flavor = "local")]
async fn two_workers_that_try_at_the_same_moment_seal_a_lane_once() {
    let dir = tempfile::tempdir().unwrap();
    let a = Worker::on(file_lanes(&dir), 1, Rc::default()).await;
    let entries = a.intake.entries.clone();
    let b = Worker::on(file_lanes(&dir), 1, Rc::new(FakeIntake::on(entries))).await;
    a.debounced(42).await;
    b.clock.advance(60 * SECOND);
    // Both have read the lane before either writes it.
    let meet = Rc::new(Barrier::new(2));
    for worker in [&a, &b] {
        *worker.host.meet.borrow_mut() = Some(meet.clone());
    }
    let (binding, key) = (binding(), key_of(42));
    let (a, b) = tokio::join!(a.batcher.seal(&binding, &key), b.batcher.seal(&binding, &key));
    let (won, lost) = if a.is_ok() { (a, b) } else { (b, a) };
    sealed(won.unwrap());
    assert!(lost.unwrap_err().is(ErrorCode::RevisionStale));
    let lane = file_lanes(&dir).get(&key).await.unwrap().unwrap();
    assert_eq!((lane.state, lane.last_sequence), (FeedbackLaneState::Sealed, 1));
}

#[tokio::test(flavor = "local")]
async fn refuses_the_stale_fence_once_the_new_holder_has_written_the_lane() {
    let dir = tempfile::tempdir().unwrap();
    let stale = Worker::on(file_lanes(&dir), 1, Rc::default()).await;
    let entries = stale.intake.entries.clone();
    let current = Worker::on(file_lanes(&dir), 2, Rc::new(FakeIntake::on(entries))).await;
    stale.intake.add(42);
    stale.intake().await;
    // The lease moves: the new holder writes the lane under fence 2.
    stale.intake.add(42);
    let consumer = feedback_batcher_consumer(&binding());
    current.intake.cursors.borrow_mut().insert(consumer, 0);
    current.intake().await;
    stale.clock.advance(60 * SECOND);
    let refused = stale.batcher.seal(&binding(), &key_of(42)).await.unwrap_err();
    assert!(refused.is(ErrorCode::RevisionStale));
    assert_eq!(refused.detail("reason").unwrap(), "fenced");
    let lane = file_lanes(&dir).get(&key_of(42)).await.unwrap().unwrap();
    assert_eq!((lane.state, lane.fence), (FeedbackLaneState::Accumulating, 2));
}

#[tokio::test(flavor = "local")]
async fn does_not_move_the_cursor_when_the_lease_is_lost_after_the_lanes_are_written() {
    let clock = clock_at("2026-12-10T12:00:00Z");
    let leases = Rc::new(InMemoryLeaseStore::new(Rc::new(clock.clone())));
    let lanes = memory_lanes();
    let ttl = 30 * SECOND;
    let on = async |fence, intake, holder| {
        Worker::leased(lanes.clone(), fence, intake, clock.clone(), &leases, holder, ttl).await
    };
    let stale = on(1, Rc::default(), "worker-a").await;
    let event_id = stale.intake.add(42);
    // The lease lapses and another worker takes it right after the stale worker's lane write.
    let (later, taken) = (clock.clone(), leases.clone());
    stale.writes.after(1, move || {
        Box::pin(async move {
            later.advance(31 * SECOND);
            take_lease(&taken, "worker-b", ttl).await;
        })
    });
    let refused = stale.batcher.intake(&binding()).await.unwrap_err();
    assert!(refused.is(ErrorCode::RunLeased));
    assert_eq!(stale.cursor(), None);
    assert_eq!(stale.lane(42).await.pending, std::slice::from_ref(&event_id));
    // The lane holds the event once; the new holder replays from the unmoved cursor.
    let entries = stale.intake.entries.clone();
    let current = on(2, Rc::new(FakeIntake::on(entries)), "worker-b").await;
    current.intake().await;
    assert_eq!(current.cursor(), Some(0));
    assert_eq!(current.lane(42).await.pending, [event_id]);
}

/// Bindings that are disabled just before they are read for the second time.
struct PausedAtSecondRead {
    stored: Rc<StoredBindings>,
    reads: Cell<usize>,
}

#[async_trait(?Send)]
impl FeedbackBindings for PausedAtSecondRead {
    async fn get(&self, binding_id: &str) -> Result<Option<FeedbackBinding>> {
        self.reads.set(self.reads.get() + 1);
        if self.reads.get() == 2 {
            self.stored.set_state(4, FeedbackBindingState::Disabled).await;
        }
        self.stored.get(binding_id).await
    }
}

#[tokio::test(flavor = "local")]
async fn does_not_move_the_cursor_when_the_binding_changed_while_the_lanes_were_written() {
    let w = Worker::new().await;
    w.intake.add(42);
    let paused = PausedAtSecondRead {
        stored: w.bindings.clone(),
        reads: Cell::default(),
    };
    let batcher = FeedbackBatcher::new(FeedbackBatcherDeps {
        bindings: Rc::new(paused),
        ..w.deps.clone()
    });
    let refused = batcher.intake(&binding()).await.unwrap_err();
    assert!(refused.is(ErrorCode::RevisionStale));
    assert_eq!(refused.detail("reason").unwrap(), "binding-not-current");
    assert_eq!(refused.message(), "binding fb-1 changed; the intake cursor stays");
    assert_eq!(w.cursor(), None);
    // Nothing is read for a binding that is no longer current.
    assert_eq!(batcher.intake(&binding()).await.unwrap(), []);
}

#[tokio::test(flavor = "local")]
async fn keeps_one_cursor_per_workspace_and_binding_so_a_re_enrolled_repository_misses_nothing() {
    let w = Worker::new().await;
    let old = w.intake.add(42);
    // An observation for the binding that re-enrolls the repository, before it is current.
    let next = w.intake.add_as(42, |mut event| {
        event.source.binding_id = "fb-2".to_owned();
        event
    });
    w.intake().await;
    assert_eq!(w.cursor(), Some(1));
    assert_eq!(w.lane(42).await.pending, std::slice::from_ref(&old));

    // Unenrolled and enrolled again as fb-2: its batcher reads from its own cursor, from the start.
    let re_enrolled = FeedbackBinding {
        binding_id: "fb-2".to_owned(),
        revision: 1,
        ..binding()
    };
    let entries = w.intake.entries.clone();
    let again = Worker::on(w.lanes.clone(), 1, Rc::new(FakeIntake::on(entries))).await;
    let batcher = FeedbackBatcher::new(FeedbackBatcherDeps {
        bindings: bindings_with(re_enrolled.clone()).await,
        ..again.deps.clone()
    });
    batcher.intake(&re_enrolled).await.unwrap();
    assert_eq!(again.cursor(), None);
    assert_eq!(again.cursor_of(&re_enrolled), Some(1));
    assert_eq!(w.lane(42).await.pending, [old, next]);
    // Another workspace's binding of the same id has its own cursor too.
    let elsewhere = FeedbackBinding {
        workspace_id: "ws_2".to_owned(),
        ..binding()
    };
    assert_ne!(
        feedback_batcher_consumer(&elsewhere),
        feedback_batcher_consumer(&binding())
    );
}

#[test]
fn names_the_consumer_as_the_typescript_does() {
    assert_eq!(
        feedback_batcher_consumer(&binding()),
        "batcher:97fbfaa573eb6a7b56dd1d032bf0028a"
    );
}

#[tokio::test(flavor = "local")]
async fn refuses_to_consume_without_a_lease_guard() {
    let w = Worker::new().await;
    w.intake.add(42);
    let batcher = FeedbackBatcher::new(FeedbackBatcherDeps {
        writer: unguarded(1),
        ..w.deps.clone()
    });
    let refused = batcher.intake(&binding()).await.unwrap_err();
    assert!(refused.is(ErrorCode::ConfigInvalid));
    assert_eq!(
        refused.message(),
        "the batcher moves the intake cursor only under its lease guard"
    );
    assert_eq!(w.cursor(), None);
}
