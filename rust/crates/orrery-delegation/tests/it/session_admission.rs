//! When a delegated session submits, when it does not, and how a cancellation settles. From the cases of
//! packages/cli/test/delegation-883.test.ts that need no second real daemon.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::{AbortController, Clock, ErrorCode, Json, LogLevel, OrreryError, Result, SystemClock, json};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{PromptOptions, TurnContext};
use orrery_delegation::daemon_session::EnrollmentGate;
use orrery_delegation::receipts::{
    DelegationReceipt, DelegationReceiptOutcome as Outcome, DelegationReceiptState as State, DelegationReceipts,
    delegation_key,
};
use orrery_model::RunOrigin;
use orrery_testkit::{Lines, local, until};

use crate::member::refusal;
use crate::session::prompt;
use crate::worker::{Fault, Parent, Worker, binding, for_turn, notes};

const ORIGIN_WORKSPACE: &str = "0b6f3c1e-4a1d-4c7e-9a52-2d6f0f8f9a11";
/// Canonical ids, as the remote checks a stated origin.
const PARENT: &str = "run_01JD0000000000000000000000";
const STEP: &str = "step_01JD0000000000000000000000";

/// A delegation's receipt before anything was sent under it.
fn reserved(run_id: &str) -> DelegationReceipt {
    let delegation_id = format!("{run_id}_step1");
    DelegationReceipt {
        revision: 0,
        instance: None,
        profile: "direct".to_owned(),
        binding: binding("remote-task"),
        parent_run_id: run_id.to_owned(),
        generation: 0,
        key: delegation_key(run_id, &delegation_id, 0),
        delegation_id,
        state: State::Reserved,
        remote_run_id: None,
        origin: None,
        collaboration: None,
        outcome: None,
        previous: None,
        updated_at: String::new(),
    }
}

struct Gate {
    enrolling: Cell<bool>,
    current: Cell<bool>,
    receipts: DelegationReceipts,
    /// Whether a receipt was there, each time the gate was asked during an enrollment.
    seen: RefCell<Vec<bool>>,
}

impl Gate {
    fn new(parent: &Parent, enrolling: bool, current: bool) -> Rc<Self> {
        Rc::new(Gate {
            enrolling: Cell::new(enrolling),
            current: Cell::new(current),
            receipts: parent.receipts(),
            seen: RefCell::default(),
        })
    }
}

impl EnrollmentGate for Gate {
    fn in_progress(&self) -> bool {
        if self.enrolling.get() {
            let receipt = self.receipts.read("run_1", "run_1_step1").unwrap();
            self.seen.borrow_mut().push(receipt.is_some());
        }
        self.enrolling.get()
    }

    fn current(&self) -> bool {
        self.current.get()
    }
}

#[test]
fn sends_the_same_admission_again_when_the_workers_catalog_is_busy() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let session = parent.open(&worker, "remote-task").await;
        worker.next(
            "runs.admit",
            Fault::Refuse("STORE_LOCK_TIMEOUT", "lock catalog.lock still held after 100ms"),
        );
        worker.next(
            "runs.admit",
            Fault::Refuse("RUN_STATE", "the first admission is still in flight"),
        );
        worker.next("runs.admit", Fault::LoseAnswer);
        session
            .prompt("ignored".into(), for_turn(parent.turn("run_1")))
            .await
            .unwrap();
        // One command, under one key: the resend can only ever admit that one run.
        let sent = worker.sent("runs.admit");
        assert_eq!(sent.len(), 4);
        assert!(sent.iter().all(|params| *params == sent[0]));
        assert_eq!(
            worker.only_run().admit["idempotencyKey"],
            json!(parent.receipt("run_1").unwrap().key)
        );
    });
}

#[test]
fn follows_a_prepared_or_recoverable_admission_to_its_end() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let session = parent.open(&worker, "remote-task").await;
        // The run is there; its admission is answered as still being prepared, then as recoverable.
        worker.slow.set(true);
        worker.next("runs.admit", Fault::LoseAnswer);
        worker.next(
            "runs.admit",
            Fault::Answer(json!({ "operationId": "retry_1", "admissionId": "direct_1", "state": "prepared" })),
        );
        let resolved = |result: Json| {
            Fault::Answer(json!({ "state": "resolved", "operationId": "retry_9", "replayed": true, "result": result }))
        };
        worker.next(
            "admissions.get",
            Fault::Answer(json!({ "state": "in-progress", "operationId": "retry_1", "recovery": "inspect-or-retry" })),
        );
        let failure = json!({ "code": "RUN_STATE", "message": "incomplete", "recovery": "reconcile" });
        worker.next(
            "admissions.get",
            resolved(json!({ "state": "recoverable-failure", "admissionId": "direct_1", "runId": "run_remote_1", "failure": failure })),
        );
        worker.next(
            "admissions.reconcile",
            resolved(json!({ "state": "accepted", "admissionId": "direct_1", "runId": "run_remote_1" })),
        );
        let running = prompt(&session, for_turn(parent.turn("run_1")));
        until(|| {
            parent
                .receipt("run_1")
                .is_some_and(|receipt| receipt.state == State::Admitted)
        })
        .await;
        worker.end_run("run_remote_1", "succeeded");
        running.await.unwrap().unwrap();
        assert_eq!(
            (
                worker.sent("admissions.get").len(),
                worker.sent("admissions.reconcile").len()
            ),
            (2, 1)
        );
        let scope = &worker.sent("runs.admit")[0]["expectedScope"];
        // The admission is asked for by the operation its first answer named.
        let asked = json!({ "operationId": "retry_1", "expectedScope": scope });
        assert_eq!(worker.sent("admissions.reconcile"), [asked]);
    });
}

#[test]
fn backs_out_and_waits_while_the_remote_is_being_enrolled() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let gate = Gate::new(&parent, true, true);
        let session = parent
            .open_with(&worker, "remote-task", |options| {
                options.enrollment = Some(gate.clone())
            })
            .await
            .unwrap();
        let running = prompt(&session, for_turn(parent.turn("run_1")));
        until(|| gate.seen.borrow().len() >= 3).await;
        // Written, then backed out at once: a running enrollment finds nothing to wait for.
        assert!(gate.seen.borrow()[0]);
        assert!(gate.seen.borrow()[1..].iter().all(|there| !there));
        assert!(worker.sent("runs.admit").is_empty());
        gate.enrolling.set(false);
        running.await.unwrap().unwrap();
        worker.only_run();
    });
}

#[test]
fn a_step_cancelled_while_the_remote_is_being_enrolled_lets_everything_else_run() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let gate = Gate::new(&parent, true, true);
        let session = parent
            .open_with(&worker, "remote-task", |options| {
                options.enrollment = Some(gate.clone())
            })
            .await
            .unwrap();
        let (abort, options) = signalled(parent.turn("run_1"));
        let running = prompt(&session, options);
        until(|| gate.seen.borrow().len() >= 2).await;
        abort.abort_default();
        // Still looked at now and then, while other work goes on.
        let looked = gate.seen.borrow().len();
        until(|| gate.seen.borrow().len() >= looked + 3).await;
        gate.enrolling.set(false);
        assert!(running.await.unwrap().unwrap_err().is(ErrorCode::Cancelled));
        assert!(worker.made_no_run());
    });
}

#[test]
fn a_settled_receipt_that_does_not_say_how_its_run_ended_is_never_replaced() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let session = parent.open(&worker, "remote-task").await;
        session
            .prompt("ignored".into(), for_turn(parent.turn("run_1")))
            .await
            .unwrap();
        let settled = parent.receipt("run_1").unwrap();
        assert_eq!(settled.state, State::Settled);
        let without = DelegationReceipt {
            outcome: None,
            ..settled
        };
        parent.receipts().write(without).unwrap();
        let again = session.prompt("ignored".into(), for_turn(parent.turn("run_1"))).await;
        assert!(again.is_err());
        worker.only_run();
    });
}

#[test]
fn refuses_and_leaves_no_receipt_when_the_remote_was_enrolled_again() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let gate = Gate::new(&parent, false, false);
        let session = parent
            .open_with(&worker, "remote-task", |options| options.enrollment = Some(gate))
            .await
            .unwrap();
        let (code, reason, message) = refusal(session.prompt("ignored".into(), for_turn(parent.turn("run_1"))).await);
        assert_eq!((code.as_str(), reason), ("DELEGATION_REFUSED", json!("scope-changed")));
        assert!(
            message.contains("was enrolled again while this step was starting"),
            "{message}"
        );
        assert!(parent.receipt("run_1").is_none());
        assert!(worker.sent("runs.admit").is_empty());
    });
}

#[test]
fn promotes_a_crashs_reservation_once_whoever_races_for_it() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        parent.receipts().create(reserved("run_1")).unwrap();
        let one = parent.open(&worker, "remote-task").await;
        let two = parent.open(&worker, "remote-task").await;
        let (one, two) = tokio::join!(
            one.prompt("ignored".into(), for_turn(parent.turn("run_1"))),
            two.prompt("ignored".into(), for_turn(parent.turn("run_1"))),
        );
        assert_eq!(one.unwrap().stop_reason, StopReason::EndTurn);
        assert_eq!(two.unwrap().stop_reason, StopReason::EndTurn);
        worker.only_run();
        let receipt = parent.receipt("run_1").unwrap();
        assert_eq!((receipt.state, receipt.generation), (State::Settled, 0));
    });
}

#[test]
fn acts_on_no_receipt_made_under_another_enrollment() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let earlier = |run_id: &str, state: State| {
            let mut receipt = reserved(run_id);
            receipt.binding.enrollment = "enrollment-0".to_owned();
            receipt.state = state;
            parent.receipts().create(receipt).unwrap();
        };
        // A cancellation left pending, and a reservation, both under the earlier enrollment of this remote.
        earlier("run_1", State::CancelPending);
        earlier("run_2", State::Reserved);
        // The sweep at open leaves the first alone; the retried step is refused, and nothing is sent.
        let session = parent.open(&worker, "remote-task").await;
        let receipt = parent.receipt("run_1").unwrap();
        assert_eq!((receipt.state, receipt.revision), (State::CancelPending, 0));
        let (_, reason, message) = refusal(session.prompt("ignored".into(), for_turn(parent.turn("run_1"))).await);
        assert_eq!(reason, json!("scope-changed"));
        assert!(
            message.starts_with("This step was delegated under remote direct as it was enrolled"),
            "{message}"
        );
        assert!(worker.sent("admissions.fence").is_empty() && worker.sent("runs.admit").is_empty());
        // Nothing was ever sent under the reservation: it is backed out, and the step goes on.
        session
            .prompt("ignored".into(), for_turn(parent.turn("run_2")))
            .await
            .unwrap();
        assert_eq!(parent.receipt("run_2").unwrap().binding, binding("remote-task"));
    });
}

// ---------------------------------------------------------------------- cancelling

fn signalled(turn: TurnContext) -> (AbortController, PromptOptions) {
    let abort = AbortController::new();
    let options = PromptOptions {
        signal: Some(abort.signal()),
        ..for_turn(turn)
    };
    (abort, options)
}

#[test]
fn never_creates_work_when_cancelled_before_the_admission_committed() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let session = parent.open(&worker, "remote-gated").await;
        // The admission is held in the network: the worker never sees it while the parent waits.
        worker.next("runs.admit", Fault::Hold);
        let (abort, options) = signalled(parent.turn("run_1"));
        let running = prompt(&session, options);
        until(|| !worker.sent("runs.admit").is_empty()).await;
        abort.abort_default();
        let error = running.await.unwrap().unwrap_err();
        assert!(error.is(ErrorCode::Cancelled));
        // Cancelling sent nothing that could admit work, and fenced the key: authoritative.
        let receipt = parent.receipt("run_1").unwrap();
        assert_eq!(
            (receipt.state, receipt.outcome),
            (State::Settled, Some(Outcome::NeverAdmitted))
        );
        assert_eq!(
            worker.sent("admissions.fence"),
            [json!({
                "idempotencyKey": receipt.key, "workflowId": "remote-gated",
                "expectedScope": worker.sent("runs.admit")[0]["expectedScope"],
            })]
        );
        // The held admission arrives late after all: the fenced key admits nothing.
        assert_eq!(worker.deliver_held(), [Err("INPUT_INVALID")]);
        assert!(worker.made_no_run());
    });
}

#[test]
fn sends_nothing_for_a_turn_that_was_already_cancelled() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let session = parent.open(&worker, "remote-task").await;
        let (abort, options) = signalled(parent.turn("run_1"));
        abort.abort_default();
        let error = session.prompt("ignored".into(), options).await.unwrap_err();
        assert_eq!(error.message(), "cancelled before the remote run was admitted");
        assert!(parent.receipt("run_1").is_none() && worker.sent("runs.admit").is_empty());
    });
}

#[test]
fn cancels_the_run_an_admission_made_when_only_its_answer_was_lost() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let session = parent
            .open_with(&worker, "remote-gated", |options| options.poll_ms = Some(200))
            .await
            .unwrap();
        worker.next("runs.admit", Fault::LoseAnswer);
        // Its first cancel finds the worker's own interpreter starting the run: busy now, not refused for good.
        worker.next(
            "runs.cancel",
            Fault::Refuse("RUN_LEASED_ELSEWHERE", "run is being interpreted by pid 1"),
        );
        let (abort, options) = signalled(parent.turn("run_1"));
        let running = prompt(&session, options);
        until(|| worker.runs.borrow().len() == 1).await;
        abort.abort_default();
        assert!(running.await.unwrap().unwrap_err().is(ErrorCode::Cancelled));
        // The fence named the run instead of claiming the key; the run was cancelled and seen ended.
        assert_eq!(worker.only_run().status, "cancelled");
        assert_eq!(worker.sent("runs.cancel").len(), 2);
        let receipt = parent.receipt("run_1").unwrap();
        assert_eq!(
            (receipt.state, receipt.outcome),
            (State::Settled, Some(Outcome::Cancelled))
        );
        assert_eq!(receipt.remote_run_id.as_deref(), Some("run_remote_1"));
    });
}

/// The system's clock, moved on by the test.
struct Shifted(Cell<i64>);

impl Clock for Shifted {
    fn now(&self) -> i64 {
        SystemClock.now() + self.0.get()
    }
}

#[test]
fn stops_sending_and_reading_a_refused_cancel_once_its_time_is_spent() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let clock = Rc::new(Shifted(Cell::default()));
        let session = parent
            .open_with(&worker, "remote-gated", |options| options.clock = clock.clone())
            .await
            .unwrap();
        let notes = notes(&session);
        let (abort, options) = signalled(parent.turn("run_1"));
        let running = prompt(&session, options);
        until(|| notes.borrow().iter().any(|note| note.starts_with("Delegated to"))).await;
        // The worker refuses every cancel as busy, and its first refusal takes more than the cancel's 30 s.
        worker.refuse_seeing("runs.cancel", "RUN_LEASED_ELSEWHERE", move || {
            clock.0.set(clock.0.get() + 31_000)
        });
        abort.abort_default();
        assert_eq!(running.await.unwrap().unwrap().stop_reason, StopReason::Cancelled);
        // One cancel, refused, and nothing sent or read after the time ran out.
        assert_eq!(worker.sent("runs.cancel").len(), 1);
        assert!(worker.sent("runs.get").is_empty());
        let receipt = parent.receipt("run_1").unwrap();
        assert_eq!((receipt.state, receipt.outcome), (State::CancelPending, None));

        // The next session to this remote takes it further.
        worker.answers_again("runs.cancel");
        parent.open(&worker, "remote-gated").await;
        assert_eq!(parent.receipt("run_1").unwrap().outcome, Some(Outcome::Cancelled));
        assert_eq!(worker.only_run().status, "cancelled");
    });
}

fn fence_finds(result: Json) -> Fault {
    Fault::Answer(json!({ "state": "resolved", "operationId": "retry_1", "replayed": true, "result": result }))
}

#[test]
fn never_reconciles_a_recoverable_admission_to_cancel_it() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let session = parent.open(&worker, "remote-task").await;
        // An admission whose answer never comes, and a fence that finds it recoverable, with a reserved run id
        // under which no run exists.
        worker.next("runs.admit", Fault::Hold);
        let failure = |code: &str| json!({ "code": code, "message": "incomplete", "recovery": "reconcile" });
        let recoverable = |code: &str| {
            fence_finds(json!({
                "state": "recoverable-failure", "admissionId": "direct_1", "runId": "run_reserved",
                "failure": failure(code),
            }))
        };
        worker.next("admissions.fence", recoverable("RUN_STATE"));
        let (abort, options) = signalled(parent.turn("run_1"));
        let running = prompt(&session, options);
        until(|| !worker.sent("runs.admit").is_empty()).await;
        abort.abort_default();
        assert!(running.await.unwrap().unwrap_err().is(ErrorCode::Cancelled));
        assert_eq!(worker.sent("runs.get"), [json!({ "runId": "run_reserved" })]);
        assert!(worker.sent("admissions.reconcile").is_empty());
        assert_eq!(worker.sent("runs.admit").len(), 1);
        let receipt = parent.receipt("run_1").unwrap();
        assert_eq!((receipt.state, receipt.remote_run_id), (State::CancelPending, None));

        // One that failed for good (#956) will never make that run.
        worker.next("admissions.fence", recoverable("GIT_REF_MOVED"));
        parent.open(&worker, "remote-task").await;
        let receipt = parent.receipt("run_1").unwrap();
        assert_eq!(
            (receipt.state, receipt.outcome),
            (State::Settled, Some(Outcome::NeverAdmitted))
        );
    });
}

#[test]
fn keeps_a_cancel_pending_while_the_workers_catalog_is_busy() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let session = parent.open(&worker, "remote-task").await;
        worker.next("runs.admit", Fault::Hold);
        worker.every(
            "admissions.fence",
            Fault::Refuse("STORE_LOCK_TIMEOUT", "lock catalog.lock still held"),
        );
        let (abort, options) = signalled(parent.turn("run_1"));
        let running = prompt(&session, options);
        until(|| !worker.sent("runs.admit").is_empty()).await;
        abort.abort_default();
        assert!(running.await.unwrap().unwrap_err().is(ErrorCode::Cancelled));
        // A busy fence decided nothing: the cancel stays pending, with no run and no new admission.
        let state = || parent.receipt("run_1").unwrap().state;
        assert_eq!(state(), State::CancelPending);

        // A later session sweeps it while the catalog is still busy: a wait, not a failure to settle.
        let lines = Lines::new();
        let open = || {
            let logger = lines.clone();
            parent.open_with(&worker, "remote-task", move |options| options.logger = logger)
        };
        open().await.unwrap();
        assert_eq!(state(), State::CancelPending);
        assert!(lines.at(LogLevel::Warn).is_empty());
        // One the worker refuses is a failure, and never fails the open.
        worker.answers_again("admissions.fence");
        worker.next("admissions.fence", Fault::Refuse("INTERNAL", "broken"));
        open().await.unwrap();
        assert_eq!(state(), State::CancelPending);
        assert_eq!(
            lines.at(LogLevel::Warn),
            ["delegation sweep could not settle a cancelled admission"]
        );

        // Once the worker answers the fence, the next sweep settles it, never by admitting.
        open().await.unwrap();
        assert_eq!(parent.receipt("run_1").unwrap().outcome, Some(Outcome::NeverAdmitted));
        assert_eq!(worker.sent("runs.admit").len(), 1);
        assert!(worker.sent("admissions.reconcile").is_empty());
    });
}

#[test]
fn waits_out_an_earlier_cancellation_before_starting_over() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let session = parent.open(&worker, "remote-task").await;
        let mut pending = reserved("run_1");
        pending.state = State::CancelPending;
        let earlier = parent.receipts().create(pending).unwrap();
        worker.next("admissions.fence", Fault::Refuse("STORE_LOCK_TIMEOUT", "busy"));
        session
            .prompt("ignored".into(), for_turn(parent.turn("run_1")))
            .await
            .unwrap();
        assert_eq!(worker.sent("admissions.fence").len(), 2);
        let receipt = parent.receipt("run_1").unwrap();
        assert_eq!((receipt.generation, receipt.outcome), (1, Some(Outcome::Succeeded)));
        assert_ne!(receipt.key, earlier.key);
        assert_eq!(worker.only_run().admit["idempotencyKey"], json!(receipt.key));
    });
}

// ---------------------------------------------------------------------- origin and git refs

fn canonical(parent: &Parent) -> TurnContext {
    let mut turn = parent.turn(PARENT);
    turn.delegation_id = STEP.to_owned();
    turn.step_run_id = STEP.to_owned();
    turn
}

#[test]
fn states_the_parent_workspace_run_and_step_to_a_worker_that_takes_them() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let open = || {
            parent.open_with(&worker, "remote-task", |options| {
                options.origin_workspace_id = Some(ORIGIN_WORKSPACE.to_owned());
            })
        };
        let session = open().await.unwrap();
        session
            .prompt("ignored".into(), for_turn(canonical(&parent)))
            .await
            .unwrap();
        let origin = json!({ "workspaceId": ORIGIN_WORKSPACE, "runId": PARENT, "stepRunId": STEP });
        assert_eq!(worker.sent("runs.admit")[0]["origin"], origin);
        let receipt = parent.receipts().read(PARENT, STEP).unwrap().unwrap();
        assert_eq!(json!(receipt.origin), origin);
        // One that is not canonical ids is left out.
        session
            .prompt("ignored".into(), for_turn(parent.turn("run_1")))
            .await
            .unwrap();
        assert_eq!(worker.sent("runs.admit")[1].get("origin"), None);

        // Nor is one stated to a worker whose hello does not list it, whatever its protocol minor.
        worker.no_longer_takes("origin");
        let session = open().await.unwrap();
        let mut turn = canonical(&parent);
        turn.run_id = "run_01JD0000000000000000000001".to_owned();
        session.prompt("ignored".into(), for_turn(turn)).await.unwrap();
        assert_eq!(worker.sent("runs.admit")[2].get("origin"), None);
    });
}

#[test]
fn replays_an_admission_with_its_origin_or_not_at_all() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        // A receipt whose admission went out with an origin, its answer never learned.
        let receipt = DelegationReceipt {
            delegation_id: STEP.to_owned(),
            key: delegation_key(PARENT, STEP, 0),
            state: State::Submitting,
            origin: Some(RunOrigin {
                step_run_id: Some(STEP.to_owned()),
                ..RunOrigin::new(ORIGIN_WORKSPACE.to_owned(), PARENT.to_owned())
            }),
            ..reserved(PARENT)
        };
        parent.receipts().create(receipt).unwrap();
        worker.no_longer_takes("origin");
        let session = parent.open(&worker, "remote-task").await;
        let (_, reason, message) = refusal(session.prompt("ignored".into(), for_turn(canonical(&parent))).await);
        assert_eq!(reason, json!("protocol"));
        assert!(message.contains("no longer takes a run origin"), "{message}");
        assert!(worker.sent("runs.admit").is_empty());
        let receipt = parent.receipts().read(PARENT, STEP).unwrap().unwrap();
        assert!(receipt.state == State::Submitting && receipt.origin.is_some());
    });
}

#[test]
fn ends_the_step_when_the_worker_cannot_work_from_its_git_ref() {
    local(async {
        const REF: &str = "refs/heads/feature/x";
        let (worker, parent) = (Worker::start(), Parent::new());
        let session = parent
            .open_with(&worker, "remote-task", |options| {
                options.agent.git_ref = Some(REF.to_owned())
            })
            .await
            .unwrap();
        let refused = json!({ "code": "NOT_SUPPORTED", "message": "no checkout", "details": { "gitRef": REF } });
        worker.next("runs.admit", Fault::Error(refused));
        let error = session
            .prompt("ignored".into(), for_turn(parent.turn("run_1")))
            .await
            .unwrap_err();
        assert_eq!(worker.sent("runs.admit")[0]["gitRef"], REF);
        assert_eq!(
            json!(error.details().unwrap()),
            json!({ "reason": "git-ref", "profile": "direct", "remoteCode": "NOT_SUPPORTED", "gitRef": REF })
        );

        // The ref moved between the worker's check and the run's creation: refused at once, not reconciled.
        let message = "git ref 'refs/heads/feature/x' cannot be used: it moved after the run was admitted";
        let moved = json!({
            "state": "recoverable-failure", "operationId": "retry_moved", "admissionId": "direct_moved",
            "runId": "run_reserved", "failure": { "code": "GIT_REF_MOVED", "message": message, "recovery": "reconcile" },
        });
        worker.next("runs.admit", Fault::Answer(moved));
        let error = session
            .prompt("ignored".into(), for_turn(parent.turn("run_2")))
            .await
            .unwrap_err();
        assert!(error.is(ErrorCode::DelegationRefused));
        assert!(error.message().ends_with(message));
        assert_eq!(
            json!(error.details().unwrap()),
            json!({ "reason": "git-ref", "profile": "direct", "remoteCode": "GIT_REF_MOVED", "gitRef": REF })
        );
        // Nothing will ever be created under that key: the receipt is settled, and a retry starts over.
        assert_eq!(parent.receipt("run_2").unwrap().outcome, Some(Outcome::NeverAdmitted));
        assert!(worker.sent("admissions.reconcile").is_empty());
        session
            .prompt("ignored".into(), for_turn(parent.turn("run_2")))
            .await
            .unwrap();
        assert_eq!(parent.receipt("run_2").unwrap().generation, 1);
    });
}

#[test]
fn ends_the_step_when_the_workers_credential_changed() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let session = parent.open(&worker, "remote-task").await;
        for (message, reason) in [
            ("expected scope does not match", "scope-changed"),
            ("operation runs.admit is not allowed", "auth"),
        ] {
            worker.next("runs.admit", Fault::Refuse("AUTH_FORBIDDEN", message));
            let refused = session.prompt("ignored".into(), for_turn(parent.turn("run_1"))).await;
            assert_eq!(refusal(refused).1, json!(reason));
        }
    });
}

// ---------------------------------------------------------------------- a pool's pick

pub fn draining(draining: &Rc<Cell<bool>>, asked: &Rc<Cell<usize>>) -> Rc<dyn Fn() -> Result<()>> {
    let (draining, asked) = (draining.clone(), asked.clone());
    Rc::new(move || {
        asked.set(asked.get() + 1);
        if !draining.get() {
            return Ok(());
        }
        let message = "Remote direct began draining from pool builders.";
        Err(OrreryError::new(ErrorCode::DelegationRefused, message)
            .with_details(json!({ "reason": "member-draining", "profile": "direct" })))
    })
}

#[test]
fn admits_nothing_on_a_pool_member_that_began_draining() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let (drains, asked): (Rc<Cell<bool>>, Rc<Cell<usize>>) = Default::default();
        let open = || {
            let before_admit = draining(&drains, &asked);
            parent.open_with(&worker, "remote-task", move |options| {
                options.require_workflow = true;
                options.before_admit = Some(before_admit);
            })
        };
        // A step admitted on the member while it was still open to new work: asked once, whatever was resent.
        worker.next("runs.admit", Fault::LoseAnswer);
        let earlier = open().await.unwrap();
        earlier
            .prompt("ignored".into(), for_turn(parent.turn("run_1")))
            .await
            .unwrap();
        assert_eq!((asked.get(), worker.sent("runs.admit").len()), (1, 2));

        // A new pick opens on it; it begins draining before the first turn admits anything.
        let picked = open().await.unwrap();
        drains.set(true);
        let (code, reason, _) = refusal(picked.prompt("ignored".into(), for_turn(parent.turn("run_2"))).await);
        assert_eq!(
            (code.as_str(), reason),
            ("DELEGATION_REFUSED", json!("member-draining"))
        );
        assert_eq!(worker.sent("runs.admit").len(), 2);
        // The reservation was backed out: nothing binds the step to the draining member.
        assert!(parent.receipt("run_2").is_none());

        // The earlier step is bound to the member by its receipt: its retry is no pick, and recovers its run.
        let bound = parent.open(&worker, "remote-task").await;
        bound
            .prompt("ignored".into(), for_turn(parent.turn("run_1")))
            .await
            .unwrap();
        assert_eq!((asked.get(), worker.sent("runs.admit").len()), (2, 2));
    });
}
