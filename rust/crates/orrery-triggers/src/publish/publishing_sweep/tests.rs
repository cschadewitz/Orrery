//! packages/engine/test/feedback-publishing-sweep.test.ts: a lane leaves `publishing` only when every
//! effect of its batch is settled; pending or uncertain effects keep it occupied; a held push holds
//! the lane with the reason; a moved branch frees it to start over; nothing is guessed.

use std::cell::Cell;

use async_trait::async_trait;
use orrery_model::{
    FeedbackBatch, FeedbackDispatchIntentReceipt, FeedbackEffectOutcome, FeedbackEffectOutcomeKind,
    FeedbackEffectOutcomePush,
};
use pretty_assertions::assert_eq;

use super::*;
use crate::publish::git_publisher::PublishResult;
use crate::testing::lanes::{AT, batch_for, clock_at, intent_for, key_of, lane_with, memory_lanes, rewrite, unguarded};

use FeedbackLaneState::{Accumulating, Held, Idle, Publishing, Running};
use FeedbackReasonCode::{
    EffectUncertain, HeadMoved, ProtectedPath, ProviderRefused, RunInterrupted, VerifyProvisional,
};
use FeedbackRunEndStatus::{Cancelled, Completed, Failed};

fn effect(state: EffectState) -> Option<PublishResult> {
    Some(PublishResult {
        state,
        outcome: None,
        blocked: None,
    })
}

/// A push that ended in `state` for `reason`, and the batch with it.
fn refused(state: EffectState, reason: FeedbackReasonCode) -> FeedbackPublicationResult {
    let outcome = FeedbackEffectOutcomePush {
        effect_id: "push-1".to_owned(),
        outcome: orrery_model::FeedbackEffectOutcomeKind::Failed,
        reason: Some(reason),
        remote_head: None,
        at: AT.to_owned(),
    };
    FeedbackPublicationResult {
        complete: true,
        push: Some(PublishResult {
            state,
            outcome: Some(FeedbackEffectOutcome::Push(outcome)),
            blocked: None,
        }),
        comment: effect(EffectState::Success),
        reason: Some(reason),
    }
}

fn pushed() -> FeedbackPublicationResult {
    FeedbackPublicationResult {
        complete: true,
        push: effect(EffectState::Success),
        comment: effect(EffectState::Success),
        reason: None,
    }
}

fn push_uncertain() -> FeedbackPublicationResult {
    FeedbackPublicationResult {
        push: effect(EffectState::Uncertain),
        ..FeedbackPublicationResult::default()
    }
}

fn comment_pending() -> FeedbackPublicationResult {
    FeedbackPublicationResult {
        push: effect(EffectState::Success),
        comment: effect(EffectState::Pending),
        ..FeedbackPublicationResult::default()
    }
}

struct Publisher {
    lanes: Rc<FeedbackLaneStore>,
    result: RefCell<FeedbackPublicationResult>,
    /// What the publication of one pull request gives instead.
    of: RefCell<Option<(i64, Result<FeedbackPublicationResult>)>>,
    published: RefCell<Vec<FeedbackRunEnd>>,
    /// Another writer moves the lane while its batch is published.
    overtaken: Cell<bool>,
    /// What the outbox says of an effect a person stops, and what publishing says from then on.
    stopped: RefCell<Option<(FeedbackEffectOutcome, FeedbackPublicationResult)>>,
    stops: RefCell<Vec<String>>,
}

#[async_trait(?Send)]
impl FeedbackPublisher for Publisher {
    async fn publish(&self, end: FeedbackRunEnd) -> Result<FeedbackPublicationResult> {
        let key = end.batch.lane.clone();
        self.published.borrow_mut().push(end);
        if self.overtaken.take() {
            let lane = self.lanes.get(&key).await?.unwrap();
            rewrite(&self.lanes, lane, 1).await;
        }
        match &*self.of.borrow() {
            Some((pr_number, result)) if *pr_number == key.pr_number => result.clone(),
            _ => Ok(self.result.borrow().clone()),
        }
    }

    async fn stop_effect(&self, _: &FeedbackLaneKey, effect_id: &str) -> Result<FeedbackEffectOutcome> {
        self.stops.borrow_mut().push(effect_id.to_owned());
        let (outcome, after) = self.stopped.borrow().clone().unwrap();
        self.of.take();
        self.result.replace(after);
        Ok(outcome)
    }
}

struct World {
    lanes: Rc<FeedbackLaneStore>,
    sweep: FeedbackPublishingSweep,
    publisher: Rc<Publisher>,
    run: Rc<Cell<Option<FeedbackRunEndStatus>>>,
}

impl World {
    fn new() -> Self {
        World::reading(32)
    }

    fn reading(limit: usize) -> Self {
        let lanes = memory_lanes();
        let publisher = Rc::new(Publisher {
            lanes: lanes.clone(),
            result: RefCell::new(pushed()),
            of: RefCell::default(),
            published: RefCell::default(),
            overtaken: Cell::default(),
            stopped: RefCell::default(),
            stops: RefCell::default(),
        });
        let run = Rc::new(Cell::new(Some(Completed)));
        let ended = run.clone();
        let sweep = FeedbackPublishingSweep::new(FeedbackPublishingDeps {
            lanes: lanes.clone(),
            clock: Rc::new(clock_at("2026-12-10T12:10:00Z")),
            writer: unguarded(1),
            publication: publisher.clone(),
            run_end: Rc::new(move |_| {
                let ended = ended.get();
                Box::pin(async move { Ok(ended) })
            }),
            limit,
        });
        World {
            lanes,
            sweep,
            publisher,
            run,
        }
    }

    /// A lane in `publishing` whose batch's run is recorded.
    async fn lane(&self, pr_number: i64) -> FeedbackLaneKey {
        self.lane_with(pr_number, Some("run_1"), |_| {}).await
    }

    async fn lane_with(
        &self,
        pr_number: i64,
        run_id: Option<&str>,
        change: impl FnOnce(&mut FeedbackLane),
    ) -> FeedbackLaneKey {
        let batch = batch_for(&key_of(pr_number));
        let writer = unguarded(1);
        self.lanes.put_batch(batch.clone(), &writer).await.unwrap();
        self.lanes.put_intent(intent_for(&batch), &writer).await.unwrap();
        if let Some(run_id) = run_id {
            let receipt = FeedbackDispatchIntentReceipt {
                operation_id: "op_1".to_owned(),
                admission_id: None,
                run_id: Some(run_id.to_owned()),
            };
            self.lanes
                .record_receipt(&batch.batch_id, receipt, &writer)
                .await
                .unwrap();
        }
        let mut lane = lane_with(&batch, Publishing);
        change(&mut lane);
        self.lanes.write(lane, None, &writer).await.unwrap();
        batch.lane
    }

    fn publishes(&self, result: FeedbackPublicationResult) {
        self.publisher.result.replace(result);
    }

    async fn swept(&self) -> Vec<(i64, FeedbackPublished)> {
        let outcomes = self.sweep.sweep().await.unwrap().into_iter();
        outcomes.map(|outcome| (outcome.key.pr_number, outcome.kind)).collect()
    }

    /// The one lane this sweep handles.
    async fn swept_one(&self) -> FeedbackPublished {
        let [(_, kind)] = <[_; 1]>::try_from(self.swept().await).unwrap();
        kind
    }

    async fn get(&self, key: &FeedbackLaneKey) -> FeedbackLane {
        self.lanes.get(key).await.unwrap().unwrap()
    }
}

/// The lane, as the sweep says it is left open: its reason, and whether it wrote that.
fn pending(kind: &FeedbackPublished, of: &FeedbackPublicationResult) -> (Option<FeedbackReasonCode>, bool) {
    let FeedbackPublished::Pending { result, reason, marked } = kind else {
        panic!("not pending: {kind:?}");
    };
    assert_eq!(result, of);
    (*reason, *marked)
}

#[tokio::test(flavor = "local")]
async fn frees_a_lane_whose_batch_is_published_keeping_the_events_that_arrived_meanwhile() {
    let t = World::new();
    let key = t.lane(1).await;
    let busy = t
        .lane_with(2, Some("run_1"), |lane| {
            lane.pending = vec!["fev_9".to_owned()];
            lane.pending_first_at = Some(AT.to_owned());
            lane.pending_last_at = Some(AT.to_owned());
        })
        .await;
    let swept = t.swept().await;
    assert!(matches!(
        &swept[..],
        [(1, FeedbackPublished::Ended), (2, FeedbackPublished::Ended)]
    ));
    let batch: FeedbackBatch = batch_for(&key);
    let end = FeedbackRunEnd {
        batch,
        run_id: "run_1".to_owned(),
        status: Completed,
    };
    assert_eq!(t.publisher.published.borrow()[0], end);
    let free = t.get(&key).await;
    assert_eq!((free.state, free.generation, free.active_batch_id), (Idle, 1, None));
    let busy = t.get(&busy).await;
    assert_eq!(
        (busy.state, &busy.pending[..]),
        (Accumulating, &["fev_9".to_owned()][..])
    );
}

#[tokio::test(flavor = "local")]
async fn frees_a_lane_with_nothing_to_push_from_a_completed_run() {
    let t = World::new();
    t.publishes(FeedbackPublicationResult {
        push: None,
        reason: Some(FeedbackReasonCode::NoCandidate),
        ..pushed()
    });
    let key = t.lane(1).await;
    assert!(matches!(t.swept_one().await, FeedbackPublished::Ended));
    let lane = t.get(&key).await;
    assert_eq!((lane.state, lane.rounds), (Idle, 1));
}

#[tokio::test(flavor = "local")]
async fn holds_a_lane_whose_run_failed_or_was_cancelled_says_why_and_gives_the_round_back() {
    for run in [Failed, Cancelled] {
        let t = World::new();
        let key = t.lane(2).await;
        t.run.set(Some(run));
        let interrupted = FeedbackPublicationResult {
            complete: true,
            reason: Some(RunInterrupted),
            ..FeedbackPublicationResult::default()
        };
        t.publishes(interrupted.clone());
        let FeedbackPublished::Held(result) = t.swept_one().await else {
            panic!("not held");
        };
        assert_eq!(result, interrupted);
        assert_eq!(t.publisher.published.borrow()[0].status, run);
        // Held with a reason, so Attention lists it; the batch is dropped and the round given back,
        // while the day's batch count stays.
        let lane = t.get(&key).await;
        assert_eq!((lane.state, lane.reason, lane.rounds), (Held, Some(RunInterrupted), 0));
        assert_eq!((lane.active_batch_id, lane.quota.batches), (None, 1));
    }
}

#[tokio::test(flavor = "local")]
async fn keeps_the_lane_publishing_while_an_effect_is_pending_or_uncertain_and_a_later_sweep_settles_it() {
    let t = World::new();
    let key = t.lane(1).await;
    t.publishes(comment_pending());
    assert_eq!(pending(&t.swept_one().await, &comment_pending()), (None, false));
    let lane = t.get(&key).await;
    assert_eq!((lane.state, lane.generation, lane.reason), (Publishing, 0, None));
    t.publishes(pushed());
    assert!(matches!(t.swept_one().await, FeedbackPublished::Ended));
    assert_eq!(t.publisher.published.borrow().len(), 2);
}

#[tokio::test(flavor = "local")]
async fn names_an_effect_left_open_for_a_person_on_the_lane_once_and_clears_it_when_it_no_longer_is() {
    let t = World::new();
    let key = t.lane(1).await;
    let says = async |state: FeedbackLaneState, reason: Option<FeedbackReasonCode>, generation: i64| {
        let lane = t.get(&key).await;
        assert_eq!((lane.state, lane.reason, lane.generation), (state, reason, generation));
    };
    t.publishes(push_uncertain());
    let uncertain = Some(EffectUncertain);
    assert_eq!(pending(&t.swept_one().await, &push_uncertain()), (uncertain, true));
    says(Publishing, uncertain, 1).await;
    // The same reason again: nothing is written.
    assert_eq!(pending(&t.swept_one().await, &push_uncertain()), (uncertain, false));
    says(Publishing, uncertain, 1).await;
    // A push whose resend is refused is open for its own reason.
    let blocked = FeedbackPublicationResult {
        push: Some(PublishResult {
            state: EffectState::Pending,
            outcome: None,
            blocked: Some(VerifyProvisional),
        }),
        ..FeedbackPublicationResult::default()
    };
    t.publishes(blocked.clone());
    let provisional = Some(VerifyProvisional);
    assert_eq!(pending(&t.swept_one().await, &blocked), (provisional, true));
    says(Publishing, provisional, 2).await;
    // Pending again without either: the reason is cleared.
    t.publishes(comment_pending());
    assert_eq!(pending(&t.swept_one().await, &comment_pending()), (None, true));
    says(Publishing, None, 3).await;
    t.publishes(pushed());
    assert!(matches!(t.swept_one().await, FeedbackPublished::Ended));
}

#[tokio::test(flavor = "local")]
async fn holds_the_lane_with_the_reason_of_a_held_or_refused_push_and_frees_it_when_the_branch_moved() {
    let t = World::new();
    for (pr_number, state, reason) in [
        (1, EffectState::Held, ProtectedPath),
        (2, EffectState::Failed, ProviderRefused),
    ] {
        let key = t.lane(pr_number).await;
        t.publishes(refused(state, reason));
        assert!(matches!(t.swept_one().await, FeedbackPublished::Held(_)));
        let lane = t.get(&key).await;
        assert_eq!((lane.state, lane.reason, lane.rounds), (Held, Some(reason), 1));
        assert_eq!(lane.active_batch_id, None);
    }
    let moved = t.lane(3).await;
    t.publishes(refused(EffectState::Failed, HeadMoved));
    assert!(matches!(t.swept_one().await, FeedbackPublished::Ended));
    assert_eq!(t.get(&moved).await.state, Idle);
}

#[tokio::test(flavor = "local")]
async fn guesses_nothing_an_unreadable_run_end_a_missing_run_id_or_another_state_leaves_the_lane() {
    let t = World::new();
    t.lane(1).await;
    t.run.set(None);
    assert!(matches!(t.swept_one().await, FeedbackPublished::Unchanged));
    t.run.set(Some(Completed));
    let no_run = t.lane_with(2, None, |_| {}).await;
    t.lane_with(3, Some("run_1"), |lane| lane.state = Running).await;
    // The rotation goes on after lane 1, which the last sweep handled, and wraps around to it.
    let swept = t.swept().await;
    assert!(matches!(
        &swept[..],
        [(2, FeedbackPublished::Unchanged), (1, FeedbackPublished::Ended)]
    ));
    assert_eq!(t.publisher.published.borrow().len(), 1);
    assert_eq!(t.get(&no_run).await.state, Publishing);
}

#[tokio::test(flavor = "local")]
async fn skips_a_lane_another_writer_moved_during_the_sweep() {
    let t = World::new();
    t.lane(1).await;
    t.publisher.overtaken.set(true);
    assert!(matches!(t.swept_one().await, FeedbackPublished::Skipped));
    assert!(matches!(t.swept_one().await, FeedbackPublished::Ended));
}

#[tokio::test(flavor = "local")]
async fn leaves_a_lane_whose_publication_failed_and_goes_on_with_the_others() {
    let t = World::new();
    let broken = t.lane(1).await;
    t.lane(2).await;
    let boom = OrreryError::plain("run unreadable");
    t.publisher.of.replace(Some((1, Err(boom))));
    let swept = t.swept().await;
    let [(1, FeedbackPublished::Error(error)), (2, FeedbackPublished::Ended)] = &swept[..] else {
        panic!("{swept:?}");
    };
    assert_eq!(error.message(), "run unreadable");
    let lane = t.get(&broken).await;
    assert_eq!((lane.state, lane.generation), (Publishing, 0));
}

#[tokio::test(flavor = "local")]
async fn handles_at_most_limit_lanes_and_rotates_past_those_that_stay_uncertain_writing_each_ones_reason_once() {
    let t = World::reading(2);
    // Lanes 1 and 2 stay uncertain on every sweep; lane 3, later in the order, is ready.
    let stuck = [t.lane(1).await, t.lane(2).await];
    let ready = t.lane(3).await;
    t.publishes(push_uncertain());
    t.publisher.of.replace(Some((3, Ok(pushed()))));
    let swept = t.swept().await;
    assert!(matches!(
        &swept[..],
        [
            (1, FeedbackPublished::Pending { .. }),
            (2, FeedbackPublished::Pending { .. })
        ]
    ));
    // The next tick starts after lane 2: lane 3 gets its turn although 1 and 2 never changed.
    let swept = t.swept().await;
    assert!(matches!(
        &swept[..],
        [(3, FeedbackPublished::Ended), (1, FeedbackPublished::Pending { .. })]
    ));
    assert_eq!(t.get(&ready).await.state, Idle);
    for key in &stuck {
        let lane = t.get(key).await;
        assert_eq!(
            (lane.state, lane.reason, lane.generation),
            (Publishing, Some(EffectUncertain), 1)
        );
    }
    t.swept().await;
    let published = t.publisher.published.borrow();
    let order: Vec<_> = published.iter().map(|end| end.batch.lane.pr_number).collect();
    assert_eq!(order, [1, 2, 3, 1, 2, 1]);
}

// ------------------------------------------------------------------ a person's stop (#454)

/// A lane waiting on an uncertain push, and the push.
struct Stuck {
    t: World,
    key: FeedbackLaneKey,
    push: String,
}

impl Stuck {
    async fn new(change: impl FnOnce(&mut FeedbackLane)) -> Self {
        let t = World::new();
        let waiting = |lane: &mut FeedbackLane| {
            lane.reason = Some(EffectUncertain);
            change(lane);
        };
        let key = t.lane_with(1, Some("run_1"), waiting).await;
        let push = feedback_effect_ids(&batch_for(&key).batch_id).push;
        t.publishes(push_uncertain());
        let by_person = Some(FeedbackReasonCode::SettledByPerson);
        let after = refused(EffectState::Failed, FeedbackReasonCode::SettledByPerson);
        let stuck = Stuck { t, key, push };
        let outcome = stuck.outcome(FeedbackEffectOutcomeKind::Failed, by_person);
        stuck.t.publisher.stopped.replace(Some((outcome, after)));
        stuck
    }

    fn outcome(&self, outcome: FeedbackEffectOutcomeKind, reason: Option<FeedbackReasonCode>) -> FeedbackEffectOutcome {
        FeedbackEffectOutcome::Push(FeedbackEffectOutcomePush {
            reason,
            ..FeedbackEffectOutcomePush::new(self.push.clone(), outcome, AT.to_owned())
        })
    }

    fn fails(&self, error: OrreryError) {
        self.t.publisher.of.replace(Some((1, Err(error))));
    }

    async fn settle_as(&self, effect_id: &str, reason: &str) -> Result<FeedbackSettled> {
        let effect = FeedbackOpenEffect {
            effect_id: effect_id.to_owned(),
            reason: reason.to_owned(),
        };
        self.t.sweep.settle(&self.key, &effect).await
    }

    async fn settle(&self) -> Result<FeedbackSettled> {
        self.settle_as(&self.push, "effect-uncertain").await
    }

    /// It is refused and nothing was stopped.
    async fn refuses(&self, effect_id: &str, reason: &str, message: &str) {
        let refused = self.settle_as(effect_id, reason).await.unwrap_err();
        assert!(refused.is(ErrorCode::RevisionStale), "{refused}");
        assert_includes(refused.message(), message);
        assert_eq!(self.t.publisher.stops.borrow().len(), 0);
        assert_eq!(self.t.get(&self.key).await.generation, 0);
    }
}

#[track_caller]
fn assert_includes(text: &str, part: &str) {
    assert!(text.contains(part), "{text}");
}

#[tokio::test(flavor = "local")]
async fn stops_the_open_push_and_frees_the_lane_for_the_next_batch() {
    let stuck = Stuck::new(|lane| {
        lane.pending = vec!["fev_9".to_owned()];
        lane.pending_first_at = Some(AT.to_owned());
        lane.pending_last_at = Some(AT.to_owned());
    })
    .await;
    let settled = stuck.settle().await.unwrap();
    assert_eq!(settled.by, FeedbackSettledBy::Person);
    assert_eq!(settled.outcome.reason(), Some(FeedbackReasonCode::SettledByPerson));
    assert_eq!(stuck.t.publisher.stops.borrow()[..], *std::slice::from_ref(&stuck.push));
    let lane = stuck.t.get(&stuck.key).await;
    assert_eq!((lane.state, lane.reason), (Accumulating, None));
    assert_eq!((lane.pending, lane.active_batch_id), (vec!["fev_9".to_owned()], None));
}

#[tokio::test(flavor = "local")]
async fn lets_a_last_reads_outcome_stand() {
    let stuck = Stuck::new(|_| {}).await;
    stuck.t.publishes(pushed());
    let success = stuck.outcome(FeedbackEffectOutcomeKind::Success, None);
    stuck.t.publisher.stopped.replace(Some((success.clone(), pushed())));
    let settled = stuck.settle().await.unwrap();
    assert_eq!((settled.by, settled.outcome), (FeedbackSettledBy::Read, success));
    // That publish freed the lane: it is not published again.
    assert_eq!(stuck.t.publisher.published.borrow().len(), 1);
    assert_eq!(stuck.t.get(&stuck.key).await.state, Idle);
}

#[tokio::test(flavor = "local")]
async fn refuses_to_stop_what_the_person_was_not_shown_or_whose_run_cannot_be_read() {
    const MOVED: &str = "is no longer open for the reason shown; read the trigger again";
    let shown = "effect-uncertain";
    let stuck = Stuck::new(|_| {}).await;
    stuck.refuses(&stuck.push, "verify-provisional", MOVED).await;
    stuck.refuses("push-other", shown, MOVED).await;
    let asks_nobody = Stuck::new(|lane| lane.reason = None).await;
    asks_nobody.refuses(&asks_nobody.push, shown, MOVED).await;
    let running = Stuck::new(|lane| (lane.state, lane.reason) = (Running, None)).await;
    running.refuses(&running.push, shown, MOVED).await;
    assert_eq!(running.t.publisher.published.borrow().len(), 0);
    let unreadable = Stuck::new(|_| {}).await;
    unreadable.t.run.set(None);
    let later = "cannot be read now; try again later";
    unreadable.refuses(&unreadable.push, shown, later).await;
}

#[tokio::test(flavor = "local")]
async fn stops_it_when_the_provider_cannot_be_read_but_not_once_the_lane_is_another_writers() {
    let down = Stuck::new(|_| {}).await;
    down.fails(OrreryError::plain("GitHub is down"));
    assert_eq!(down.settle().await.unwrap().by, FeedbackSettledBy::Person);
    assert_eq!(down.t.get(&down.key).await.state, Idle);
    let fenced = Stuck::new(|_| {}).await;
    fenced.fails(OrreryError::new(ErrorCode::RevisionStale, "the tenure ended"));
    fenced
        .refuses(&fenced.push, "effect-uncertain", "the tenure ended")
        .await;
}
