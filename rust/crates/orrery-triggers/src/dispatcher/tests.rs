//! packages/engine/test/feedback-dispatcher.test.ts: the intent is stored before admission is
//! asked, a lost answer replays the same key and command, one of two dispatchers makes the call, a
//! changed command under the key is a conflict and no run, and a moved head or a revoked principal
//! stops the batch.

use orrery_base::FakeClock;
use orrery_store::InMemoryLeaseStore;
use pretty_assertions::assert_eq;
use tokio::sync::Barrier;

use super::*;
use crate::testing::intake::{SHA_A, SHA_C};
use crate::testing::lanes::{
    AT, Claim, DispatcherHost, LeasedWrites, StoredBindings, accepted, batch_for, binding, bindings_with, clock_at,
    dispatcher, eligible, file_lanes, key_of, lane_with, memory_lanes, refused, rewrite, take_lease, unguarded,
};

use FeedbackLaneState::{Accumulating, Dispatched, Held, Running, Sealed, Uncertain};
use FeedbackReasonCode as Reason;

const TTL: i64 = 600_000;

struct World {
    dispatcher: FeedbackDispatcher,
    lanes: Rc<FeedbackLaneStore>,
    clock: FakeClock,
    host: Rc<DispatcherHost>,
    bindings: Rc<StoredBindings>,
    leases: Rc<InMemoryLeaseStore>,
    writes: Rc<LeasedWrites>,
    batch: FeedbackBatch,
}

impl World {
    /// The batch of pull request 42 sealed, and nothing asked.
    async fn sealed() -> Self {
        let world = World::on(memory_lanes(), |_| {}).await;
        world.seal().await;
        world
    }

    async fn on(lanes: Rc<FeedbackLaneStore>, change: impl FnOnce(&mut DispatcherHost)) -> Self {
        let clock = clock_at("2026-12-10T12:01:00Z");
        let leases = Rc::new(InMemoryLeaseStore::new(Rc::new(clock.clone())));
        let writes = LeasedWrites::new(&leases, take_lease(&leases, "dispatcher-a", TTL).await);
        let bindings = bindings_with(binding()).await;
        let mut host = DispatcherHost::new(&lanes);
        change(&mut host);
        let host = Rc::new(host);
        World {
            dispatcher: dispatcher(&host, &clock, &bindings, writes.writer(1)),
            lanes,
            clock,
            host,
            bindings,
            leases,
            writes,
            batch: batch_for(&key_of(42)),
        }
    }

    async fn seal(&self) {
        let batch = self.batch.clone();
        let lane = lane_with(&batch, Sealed);
        self.lanes.put_batch(batch, &unguarded(1)).await.unwrap();
        self.lanes.write(lane, None, &unguarded(1)).await.unwrap();
    }

    /// The lane dispatched, by a call that left nothing under the key.
    async fn dispatched_unclaimed() -> Self {
        let world = World::sealed().await;
        world.host.unreachable.set(true);
        assert_eq!(world.dispatch().await, world.pending());
        world.host.unreachable.set(false);
        assert_eq!(world.lane().await.state, Dispatched);
        world
    }

    async fn try_dispatch(&self) -> Result<FeedbackDispatchOutcome> {
        self.dispatcher.dispatch(&binding(), &key_of(42)).await
    }

    async fn dispatch(&self) -> FeedbackDispatchOutcome {
        self.try_dispatch().await.unwrap()
    }

    async fn lane(&self) -> FeedbackLane {
        self.lanes.get(&key_of(42)).await.unwrap().unwrap()
    }

    /// The lane's state and reason.
    async fn standing(&self) -> (FeedbackLaneState, Option<Reason>) {
        let lane = self.lane().await;
        (lane.state, lane.reason)
    }

    async fn intent(&self) -> Option<FeedbackDispatchIntent> {
        self.lanes.get_intent(&self.batch.batch_id).await.unwrap()
    }

    async fn receipt(&self) -> FeedbackDispatchIntentReceipt {
        self.intent().await.unwrap().receipt.unwrap()
    }

    fn calls(&self) -> Vec<FeedbackDispatchIntent> {
        self.host.admission.calls.borrow().clone()
    }

    /// Admission's next answer.
    fn answer(&self, answer: FeedbackAdmissionAnswer) {
        *self.host.admission.next.borrow_mut() = Some(answer);
    }

    /// What is claimed under the batch's key.
    fn claim(&self, command: FeedbackDispatchIntentCommand, answer: FeedbackAdmissionAnswer) {
        let key = feedback_idempotency_key(&self.batch.batch_id);
        let claim = Claim { command, answer };
        self.host.admission.claims.borrow_mut().insert(key, claim);
    }

    fn superseded(&self, reason: Reason) -> FeedbackDispatchOutcome {
        let batch_id = self.batch.batch_id.clone();
        FeedbackDispatchOutcome::Superseded { batch_id, reason }
    }

    fn uncertain(&self, reason: Reason) -> FeedbackDispatchOutcome {
        let batch_id = self.batch.batch_id.clone();
        FeedbackDispatchOutcome::Uncertain { batch_id, reason }
    }

    fn pending(&self) -> FeedbackDispatchOutcome {
        FeedbackDispatchOutcome::Pending {
            batch_id: self.batch.batch_id.clone(),
        }
    }

    fn running(&self) -> FeedbackDispatchOutcome {
        FeedbackDispatchOutcome::Running {
            batch_id: self.batch.batch_id.clone(),
            operation_id: "op_1".to_owned(),
            run_id: "run_1".to_owned(),
        }
    }

    /// The intent the batch is dispatched with.
    fn built(&self, created_at: &str) -> FeedbackDispatchIntent {
        let batch_id = self.batch.batch_id.clone();
        FeedbackDispatchIntent {
            batch_id: batch_id.clone(),
            lane: key_of(42),
            idempotency_key: format!("feedback.{batch_id}"),
            principal_id: "feedback-trigger.fb-1".to_owned(),
            command: FeedbackDispatchIntentCommand {
                workflow_id: "address-feedback".to_owned(),
                expected_workflow_revision: "rev-1".to_owned(),
                git_ref: "refs/heads/feature/x".to_owned(),
                expected_git_ref_object: SHA_A.to_owned(),
                // Only the batch id and provider ids: no text, paths, commands or secret names.
                vars: FeedbackDispatchIntentCommandVars {
                    batch_id,
                    repository_id: 7001,
                    pr_number: 42,
                },
            },
            created_at: created_at.to_owned(),
            receipt: None,
        }
    }
}

fn receipt(operation: &str, admission: Option<&str>, run: Option<&str>) -> FeedbackDispatchIntentReceipt {
    FeedbackDispatchIntentReceipt {
        operation_id: operation.to_owned(),
        admission_id: admission.map(str::to_owned),
        run_id: run.map(str::to_owned),
    }
}

use FeedbackDispatchOutcome::Waiting;

#[tokio::test(flavor = "local")]
async fn stores_the_intent_before_asking_then_records_the_receipt_and_runs() {
    let w = World::sealed().await;
    assert_eq!(w.dispatch().await, w.running());
    let (intent, lane) = w.host.stored_first.take().unwrap();
    assert_eq!(intent, w.built("2026-12-10T12:01:00.000Z"));
    assert_eq!((lane.state, lane.generation), (Dispatched, 1));
    assert_eq!(w.receipt().await, receipt("op_1", Some("adm_1"), Some("run_1")));
    let lane = w.lane().await;
    assert_eq!((lane.state, lane.generation), (Running, 2));
    assert_eq!(lane.active_batch_id.as_ref(), Some(&w.batch.batch_id));
    // A running lane is not dispatched again.
    assert_eq!(w.dispatch().await, Waiting);
    assert_eq!(*w.host.admission.runs.borrow(), ["run_1"]);
}

#[tokio::test(flavor = "local")]
async fn reconciles_a_lost_answer_by_looking_the_key_up_and_gets_the_original_admission() {
    let w = World::sealed().await;
    w.host.admission.lose_next.set(true);
    assert_eq!(w.dispatch().await, w.pending());
    assert_eq!(w.lane().await.state, Dispatched);
    // Meanwhile the workflow revision changed: what was claimed is still the original.
    *w.host.revision.borrow_mut() = Some("rev-2".to_owned());
    w.clock.advance(30_000);
    // The next pass looks the key up, read only, and records the original admission: no new ask.
    assert_eq!(w.dispatcher.pass(&binding()).await.unwrap(), [w.running()]);
    assert_eq!(w.host.admission.lookups.get(), 1);
    assert_eq!(w.calls().len(), 1);
    assert_eq!(*w.host.admission.runs.borrow(), ["run_1"]);
}

#[tokio::test(flavor = "local")]
async fn hands_a_claim_still_in_progress_to_the_recovery_sweep_and_asks_nothing() {
    let w = World::sealed().await;
    w.host.admission.lose_next.set(true);
    w.dispatch().await;
    // The process admitting under the key died after it claimed the key and before it answered.
    let operation_id = Some("op_1".to_owned());
    w.claim(w.built(AT).command, FeedbackAdmissionAnswer::Pending { operation_id });
    assert_eq!(w.dispatch().await, w.uncertain(Reason::AdmissionUncertain));
    assert_eq!(w.standing().await, (Uncertain, Some(Reason::AdmissionUncertain)));
    assert_eq!(w.receipt().await, receipt("op_1", None, None));
    assert_eq!(w.calls().len(), 1);
    // The sweep reconciles it; the dispatcher leaves an uncertain lane alone.
    assert_eq!(w.dispatch().await, Waiting);
}

#[tokio::test(flavor = "local")]
async fn uses_an_intent_stored_before_a_crash_not_a_rebuilt_one() {
    let w = World::sealed().await;
    let before = w.built(AT);
    w.lanes.put_intent(before.clone(), &unguarded(1)).await.unwrap();
    w.dispatch().await;
    assert_eq!(w.calls(), [before]);
}

#[tokio::test(flavor = "local")]
async fn refuses_a_different_command_under_a_stored_intent() {
    let w = World::sealed().await;
    w.dispatch().await;
    // Another daemon build would compute another revision for the same batch.
    *w.host.revision.borrow_mut() = Some("rev-2".to_owned());
    let again = FeedbackLane {
        state: Sealed,
        ..w.lane().await
    };
    rewrite(&w.lanes, again, 1).await;
    assert!(w.try_dispatch().await.unwrap_err().is(ErrorCode::RetryConflict));
    assert_eq!(w.calls().len(), 1);
}

#[tokio::test(flavor = "local")]
async fn holds_the_lane_when_the_key_already_holds_another_command() {
    let w = World::sealed().await;
    let other = FeedbackDispatchIntentCommand {
        workflow_id: "another".to_owned(),
        ..w.built(AT).command
    };
    w.claim(other, accepted(7));
    let held = FeedbackDispatchOutcome::Held {
        batch_id: w.batch.batch_id.clone(),
        reason: Reason::RetryConflict,
    };
    assert_eq!(w.dispatch().await, held);
    assert_eq!(w.standing().await, (Held, Some(Reason::RetryConflict)));
    assert_eq!(w.lane().await.active_batch_id.as_ref(), Some(&w.batch.batch_id));
    assert!(w.host.admission.runs.borrow().is_empty());
}

#[tokio::test(flavor = "local")]
async fn supersedes_the_batch_when_the_head_moved_before_the_call_or_admission_found_it_moved() {
    let w = World::sealed().await;
    *w.host.pr.borrow_mut() = eligible(SHA_C);
    assert_eq!(w.dispatch().await, w.superseded(Reason::HeadMoved));
    let lane = w.lane().await;
    assert_eq!((lane.state, lane.rounds), (Accumulating, 0));
    assert_eq!(lane.pending, ["fev_42"]);
    assert_eq!(w.calls(), []);
    assert_eq!(w.intent().await, None);

    let w = World::sealed().await;
    w.answer(FeedbackAdmissionAnswer::Refused {
        reason: FeedbackAdmissionRefusal::HeadMoved,
        operation_id: Some("op_1".to_owned()),
        admission_id: Some("adm_1".to_owned()),
    });
    assert_eq!(w.dispatch().await, w.superseded(Reason::HeadMoved));
    let lane = w.lane().await;
    assert_eq!(lane.state, Accumulating);
    assert_eq!(lane.pending, ["fev_42"]);
    assert_eq!(w.receipt().await, receipt("op_1", Some("adm_1"), None));
}

#[tokio::test(flavor = "local")]
async fn holds_the_lane_with_the_routers_reason_when_the_pull_request_is_not_eligible() {
    let w = World::sealed().await;
    *w.host.pr.borrow_mut() = FeedbackPullRequestNow::Ineligible(Reason::PrDraft);
    assert_eq!(w.dispatch().await, w.superseded(Reason::PrDraft));
    assert_eq!(w.standing().await, (Held, Some(Reason::PrDraft)));
    let lane = w.lane().await;
    assert_eq!(lane.pending, ["fev_42"]);
    assert_eq!(lane.active_batch_id, None);
}

#[tokio::test(flavor = "local")]
async fn supersedes_a_batch_sealed_under_another_binding_revision() {
    let w = World::sealed().await;
    w.bindings.edit(4, |binding| binding).await;
    assert_eq!(w.dispatch().await, w.superseded(Reason::BindingNotCurrent));
    assert_eq!(w.calls(), []);
}

#[tokio::test(flavor = "local")]
async fn suspends_the_binding_when_its_principal_or_profile_is_not_current() {
    for (revoked, reason) in [(true, Reason::PrincipalRevoked), (false, Reason::ProfileChanged)] {
        let w = World::sealed().await;
        w.host.principal_current.set(!revoked);
        w.host.profile_current.set(revoked);
        assert_eq!(w.dispatch().await, FeedbackDispatchOutcome::Suspended { reason });
        assert_eq!(*w.host.suspended.borrow(), [reason]);
        let lane = w.lane().await;
        assert_eq!((lane.state, lane.generation), (Sealed, 0));
        assert_eq!(w.calls(), []);
    }
    let w = World::sealed().await;
    let unprincipled = |binding| FeedbackBinding {
        principal: None,
        ..binding
    };
    w.bindings.edit(4, unprincipled).await;
    let reason = Reason::PrincipalRevoked;
    assert_eq!(w.dispatch().await, FeedbackDispatchOutcome::Suspended { reason });
}

#[tokio::test(flavor = "local")]
async fn leaves_the_lane_uncertain_when_the_principal_was_revoked_between_the_check_and_the_call() {
    let w = World::sealed().await;
    w.answer(refused(FeedbackAdmissionRefusal::PrincipalRevoked));
    assert_eq!(w.dispatch().await, w.uncertain(Reason::PrincipalRevoked));
    assert_eq!(*w.host.suspended.borrow(), [Reason::PrincipalRevoked]);
    let lane = w.lane().await;
    assert_eq!(lane.state, Uncertain);
    assert_eq!(lane.active_batch_id.as_ref(), Some(&w.batch.batch_id));
}

#[tokio::test(flavor = "local")]
async fn leaves_an_admission_that_needs_reconciling_uncertain_for_the_sweep() {
    let w = World::sealed().await;
    w.answer(FeedbackAdmissionAnswer::Reconcile {
        operation_id: "op_1".to_owned(),
        admission_id: "adm_1".to_owned(),
        run_id: Some("run_1".to_owned()),
    });
    assert_eq!(w.dispatch().await, w.uncertain(Reason::AdmissionUncertain));
    assert_eq!(w.standing().await, (Uncertain, Some(Reason::AdmissionUncertain)));
    assert_eq!(w.receipt().await, receipt("op_1", Some("adm_1"), Some("run_1")));
    assert_eq!(w.dispatcher.pass(&binding()).await.unwrap(), []);
    assert_eq!(w.calls().len(), 1);
}

#[tokio::test(flavor = "local")]
async fn does_not_replay_a_dispatched_lane_of_a_disabled_binding() {
    let w = World::dispatched_unclaimed().await;
    w.bindings.set_state(4, FeedbackBindingState::Disabled).await;
    assert_eq!(w.dispatch().await, Waiting);
    assert_eq!(w.host.admission.lookups.get(), 1);
    assert_eq!(w.calls(), []);
}

#[tokio::test(flavor = "local")]
async fn a_new_admission_for_a_dispatched_lane_is_checked_again() {
    let w = World::dispatched_unclaimed().await;
    w.host.profile_current.set(false);
    let reason = Reason::ProfileChanged;
    assert_eq!(w.dispatch().await, FeedbackDispatchOutcome::Suspended { reason });
    assert_eq!(w.calls(), []);
}

#[tokio::test(flavor = "local")]
async fn supersedes_when_the_stored_intent_is_not_what_would_be_built_now() {
    let w = World::dispatched_unclaimed().await;
    *w.host.revision.borrow_mut() = Some("rev-2".to_owned());
    assert_eq!(w.dispatch().await, w.superseded(Reason::BindingNotCurrent));
    assert_eq!(w.calls(), []);
    let lane = w.lane().await;
    assert_eq!(lane.state, Accumulating);
    assert_eq!(lane.pending, ["fev_42"]);
}

#[tokio::test(flavor = "local")]
async fn supersedes_after_a_pause_and_resume_asking_nothing() {
    let w = World::dispatched_unclaimed().await;
    w.bindings.set_state(4, FeedbackBindingState::Disabled).await;
    assert_eq!(w.dispatch().await, Waiting);
    w.bindings.set_state(5, FeedbackBindingState::Enabled).await;
    assert_eq!(w.dispatch().await, w.superseded(Reason::BindingNotCurrent));
    assert_eq!(w.calls(), []);
}

#[tokio::test(flavor = "local")]
async fn admits_again_with_the_stored_intent_only_when_every_check_still_holds() {
    let w = World::dispatched_unclaimed().await;
    w.clock.advance(30_000);
    assert_eq!(w.dispatch().await, w.running());
    assert_eq!(w.calls(), [w.built("2026-12-10T12:01:00.000Z")]);
}

/// Dispatch with `between` run right after the lane is written `dispatched`, before the call.
async fn interrupted(between: impl AsyncFnOnce(&World) + 'static) -> (Rc<World>, FeedbackDispatchOutcome) {
    let w = Rc::new(World::sealed().await);
    let during = w.clone();
    // The intent is the first write, the lane the second.
    w.writes.after(2, move || {
        Box::pin(async move {
            assert_eq!(during.lane().await.state, Dispatched);
            between(&during).await;
        })
    });
    let outcome = w.dispatch().await;
    (w, outcome)
}

#[tokio::test(flavor = "local")]
async fn asks_nothing_when_the_lease_is_lost() {
    let (w, outcome) = interrupted(async |w| {
        w.clock.advance(TTL + 1000);
        take_lease(&w.leases, "dispatcher-b", TTL).await;
    })
    .await;
    assert_eq!(outcome, Waiting);
    assert_eq!(w.calls(), []);
    assert_eq!(w.lane().await.state, Dispatched);
}

#[tokio::test(flavor = "local")]
async fn suspends_and_asks_nothing_when_the_profile_changed() {
    let (w, outcome) = interrupted(async |w| w.host.profile_current.set(false)).await;
    let reason = Reason::ProfileChanged;
    assert_eq!(outcome, FeedbackDispatchOutcome::Suspended { reason });
    assert_eq!(*w.host.suspended.borrow(), [reason]);
    assert_eq!(w.calls(), []);
}

#[tokio::test(flavor = "local")]
async fn asks_nothing_when_the_binding_was_paused_or_changed() {
    let (w, outcome) = interrupted(async |w| w.bindings.set_state(4, FeedbackBindingState::Disabled).await).await;
    assert_eq!(outcome, Waiting);
    assert_eq!(w.calls(), []);
}

#[tokio::test(flavor = "local")]
async fn hands_the_admission_a_boundary_that_refuses_once_anything_changes_during_the_call() {
    let w = World::sealed().await;
    w.host.changes_during.set(true);
    assert_eq!(w.dispatch().await, w.pending());
    let (expected, refusal) = w.host.boundary.take().unwrap();
    assert_eq!(expected, ("fb-1".to_owned(), 4));
    assert_eq!(
        feedback_boundary_refusal(&refusal),
        Some(FeedbackBoundaryRefusal::ProfileChanged)
    );
    assert_eq!(refusal.message(), "binding fb-1's profile changed");
}

#[tokio::test(flavor = "local")]
async fn refuses_to_dispatch_without_a_lease_guard() {
    let w = World::sealed().await;
    let unguarded = dispatcher(&w.host, &w.clock, &w.bindings, unguarded(1));
    let refused = unguarded.dispatch(&binding(), &key_of(42)).await.unwrap_err();
    assert!(refused.is(ErrorCode::ConfigInvalid));
    assert_eq!(refused.message(), "the dispatcher admits only under its lease guard");
    assert_eq!(w.calls(), []);
}

#[tokio::test(flavor = "local")]
async fn of_two_dispatchers_on_one_store_one_makes_the_call() {
    let dir = tempfile::tempdir().unwrap();
    let a = World::on(file_lanes(&dir), |_| {}).await;
    let b = World::on(file_lanes(&dir), |host| host.admission = a.host.admission.clone()).await;
    b.clock.advance(5_000);
    a.seal().await;
    // Both have read the sealed lane before either stores its intent.
    let meet = Rc::new(Barrier::new(2));
    for world in [&a, &b] {
        *world.host.meet.borrow_mut() = Some(meet.clone());
    }
    let (first, second) = tokio::join!(a.dispatch(), b.dispatch());
    let mut outcomes = [first, second];
    outcomes.sort_by_key(|outcome| *outcome == Waiting);
    assert_eq!(outcomes, [a.running(), Waiting]);
    assert_eq!(a.calls().len(), 1);
    assert_eq!(*a.host.admission.runs.borrow(), ["run_1"]);
    assert_eq!(a.lane().await.state, Running);
}

#[tokio::test(flavor = "local")]
async fn refuses_a_dispatcher_whose_fence_is_stale() {
    let dir = tempfile::tempdir().unwrap();
    let w = World::on(file_lanes(&dir), |_| {}).await;
    w.seal().await;
    // A successor wrote the lane under fence 2.
    rewrite(&w.lanes, w.lane().await, 2).await;
    assert_eq!(w.dispatch().await, Waiting);
    assert_eq!(w.calls(), []);
}
