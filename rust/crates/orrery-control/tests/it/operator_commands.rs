//! From packages/daemon/test/operator-command-retry.test.ts: keyed answers and cancels over the real
//! retry claims and a run's log. That suite also runs whole, over the wire, with the Rust daemon.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::admission_retry::RegisteredRetryClaims;
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_control::operator_commands::{
    OperatorAnswerCommand, OperatorCancelCommand, OperatorCommandEffects, OperatorCommandKind, OperatorCommandModel,
    OperatorCommandRuns,
};
use orrery_core::events::reduce_run;
use orrery_js::json::{from_value, to_value};
use orrery_model::admission_retry::{
    AdmissionRetryFaults, RetryAuthority, RetryOperationKind, RetryOptions, RetryPhase, RetryRecord,
};
use orrery_model::{HumanInputRequest, OrreryEvent, RunState};
use orrery_protocol::errors::wire_error;
use orrery_reads::presentation_revision;
use orrery_run::orchestrator::{AnswerGuard, CancelGuard};
use orrery_testkit::claims::MemoryRetryClaims;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

/// A run parked at a gate, as its log. Its effects check and append as the engine does under the
/// run's lease.
#[derive(Default)]
struct Run {
    log: RefCell<Vec<Json>>,
    cancels_asked: Cell<usize>,
    /// Takes the caller's grant away while the lease is taken.
    revoke_under_lease: RefCell<Option<Rc<Cell<bool>>>>,
    /// Stops once, before the append of this event type.
    stop_before: Cell<Option<&'static str>>,
}

impl Run {
    fn append(&self, kind: &'static str, payload: Json) -> Result<()> {
        if self.stop_before.get() == Some(kind) {
            self.stop_before.set(None);
            return Err(OrreryError::plain("process died before the append"));
        }
        let mut log = self.log.borrow_mut();
        let seq = log.len();
        log.push(json!({
            "id": format!("evt_{seq}"), "seq": seq, "at": format!("2026-07-01T00:00:{seq:02}.000Z"),
            "runId": "run_1", "type": kind, "payload": payload,
        }));
        Ok(())
    }

    fn parked() -> Rc<Run> {
        let run = Rc::new(Run::default());
        let workspace = json!({ "hostId": "local", "cwd": "/w", "provider": "local" });
        let created = json!({
            "workflowId": "review", "workflowVersion": "1", "vars": {}, "workspace": workspace, "depth": 0,
        });
        run.append("run.created", created).unwrap();
        run.append("run.started", json!({})).unwrap();
        let step = json!({ "stepRunId": "step_1", "nodeId": "gate", "nodeType": "gate", "attempt": 1 });
        run.append("step.scheduled", step).unwrap();
        run.append("step.started", json!({ "stepRunId": "step_1", "inputArtifactIds": [] }))
            .unwrap();
        let options = json!([{ "id": "approve", "label": "Approve" }, { "id": "reject", "label": "Reject" }]);
        let request = json!({
            "stepRunId": "step_1", "requestId": "hin_1", "kind": "decision", "question": "Continue?",
            "options": options, "context": {},
        });
        run.append("human.requested", request).unwrap();
        run.append("run.paused", json!({ "reason": "waiting" })).unwrap();
        run
    }

    fn state(&self) -> RunState {
        reduce_run(&self.events_now()).unwrap()
    }

    fn events_now(&self) -> Vec<OrreryEvent> {
        self.log
            .borrow()
            .iter()
            .map(|event| from_value(event.clone()).unwrap())
            .collect()
    }

    fn request(&self) -> HumanInputRequest {
        self.state().human_inputs["hin_1"].clone()
    }

    fn of_type(&self, kind: &str) -> Vec<Json> {
        let log = self.log.borrow();
        let found = log.iter().filter(|event| event["type"] == kind);
        found.map(|event| event["payload"].clone()).collect()
    }

    fn lease(&self) {
        if let Some(allowed) = self.revoke_under_lease.take() {
            allowed.set(false);
        }
    }
}

#[async_trait(?Send)]
impl OperatorCommandRuns for Run {
    async fn get_state(&self, _: &str) -> Result<RunState> {
        Ok(self.state())
    }
    async fn events(&self, _: &str) -> Result<Vec<OrreryEvent>> {
        Ok(self.events_now())
    }
}

#[async_trait(?Send)]
impl OperatorCommandEffects for Run {
    async fn answer(&self, command: &OperatorAnswerCommand, guard: AnswerGuard) -> Result<()> {
        self.lease();
        if let Some(before) = guard.before_answer {
            before(self.request(), self.state()).await?;
        }
        if self.request().answer.is_some() {
            return Err(OrreryError::new(ErrorCode::RunState, "already answered"));
        }
        let payload = json!({
            "stepRunId": command.step_run_id, "requestId": command.request_id, "answer": command.option_id,
            "commandId": guard.command_id,
        });
        self.append("human.answered", payload)
    }

    async fn cancel(&self, _: &OperatorCancelCommand, guard: CancelGuard) -> Result<()> {
        self.cancels_asked.set(self.cancels_asked.get() + 1);
        self.lease();
        if let Some(before) = guard.before_cancel {
            before().await?;
        }
        self.append("run.cancelled", json!({ "commandId": guard.command_id }))
    }
}

struct Caller {
    principal: &'static str,
    allowed: Rc<Cell<bool>>,
}

#[async_trait(?Send)]
impl RetryAuthority for Caller {
    fn principal_id(&self) -> &str {
        self.principal
    }
    fn workspace_id(&self) -> &str {
        "workspace"
    }
    async fn authorize(&self, _: &Json) -> Result<()> {
        if self.allowed.get() {
            Ok(())
        } else {
            Err(OrreryError::plain("credential revoked"))
        }
    }
}

struct Fixture {
    run: Rc<Run>,
    store: Rc<MemoryRetryClaims>,
    model: OperatorCommandModel,
    owner: Rc<Caller>,
}

fn caller(principal: &'static str) -> Rc<Caller> {
    Rc::new(Caller {
        principal,
        allowed: Rc::new(Cell::new(true)),
    })
}

fn fixture() -> Fixture {
    let faults = Rc::new(AdmissionRetryFaults);
    let store = Rc::new(MemoryRetryClaims::new(faults.clone()));
    let claims = Rc::new(RegisteredRetryClaims::new(store.clone(), faults));
    let run = Run::parked();
    Fixture {
        model: OperatorCommandModel::new(claims, run.clone()).unwrap(),
        run,
        store,
        owner: caller("owner"),
    }
}

fn approve() -> OperatorAnswerCommand {
    OperatorAnswerCommand::new("run_1".into(), "step_1".into(), "hin_1".into(), "approve".into())
}

impl Fixture {
    async fn answer_as(&self, caller: &Rc<Caller>, command: &OperatorAnswerCommand, key: &str) -> Result<Json> {
        let answered = self
            .model
            .answer(command, RetryOptions::keyed(key), caller.clone(), self.run.clone());
        answered.await.map(|receipt| to_value(&receipt))
    }

    async fn answer(&self, command: &OperatorAnswerCommand, key: &str) -> Result<Json> {
        self.answer_as(&self.owner, command, key).await
    }

    async fn cancel(&self, key: &str) -> Result<Json> {
        self.cancel_for(None, key).await
    }

    async fn cancel_for(&self, reason: Option<&str>, key: &str) -> Result<Json> {
        let command = OperatorCancelCommand {
            reason: reason.map(str::to_owned),
            ..OperatorCancelCommand::new("run_1".into())
        };
        let retry = RetryOptions::keyed(key);
        let cancelled = self.model.cancel(&command, retry, self.owner.clone(), self.run.clone());
        cancelled.await.map(|receipt| to_value(&receipt))
    }

    async fn status(&self, kind: OperatorCommandKind, key: &str, caller: &Caller) -> Json {
        to_value(&self.model.status(kind, key, caller).await.unwrap())
    }

    /// The process stops just short of publishing the receipt of an operation.
    fn stop_before_receipt(&self, kind: RetryOperationKind) {
        let mut stopped = false;
        self.store.writing.replace(Some(Box::new(move |record: &RetryRecord| {
            if stopped || record.scope.kind != kind || record.phase != RetryPhase::Accepted {
                return Ok(());
            }
            stopped = true;
            Err(OrreryError::plain("process died before the receipt was published"))
        })));
    }
}

fn code(answer: Result<Json>) -> String {
    wire_error(&answer.expect_err("a refusal")).code
}

fn receipt(operation_id: &Json, replayed: bool, result: Json) -> Json {
    json!({ "state": "resolved", "operationId": operation_id, "replayed": replayed, "result": result })
}

fn recorded() -> Json {
    json!({ "runId": "run_1", "requestId": "hin_1", "outcome": "recorded" })
}

fn ended(outcome: &str, status: &str) -> Json {
    json!({ "runId": "run_1", "outcome": outcome, "status": status })
}

fn absent() -> Json {
    json!({ "state": "absent" })
}

#[test]
fn answers_once_for_a_double_submit_and_is_found_by_its_key() {
    local(async {
        let f = fixture();
        let command = approve();
        let (one, two) = tokio::join!(f.answer(&command, "answer-key"), f.answer(&command, "answer-key"));
        // A duplicate at the same time either replays the receipt or is told that the same
        // operation is in progress.
        let settled: Vec<Json> = [one, two].into_iter().map(Result::unwrap).collect();
        let first = settled.iter().find(|receipt| receipt["state"] == "resolved").unwrap();
        let id = &first["operationId"];
        assert_eq!(
            f.answer(&command, "answer-key").await.unwrap(),
            receipt(id, true, recorded())
        );
        let answers = f.run.of_type("human.answered");
        assert_eq!(answers.len(), 1);
        assert_eq!(&answers[0]["commandId"], id);

        let reject = OperatorAnswerCommand {
            option_id: "reject".into(),
            ..approve()
        };
        assert_eq!(code(f.answer(&reject, "answer-key").await), "RETRY_CONFLICT");

        use OperatorCommandKind::{Answer, Cancel};
        let found = f.status(Answer, "answer-key", &f.owner).await;
        assert_eq!(found, receipt(id, true, recorded()));
        assert_eq!(f.status(Answer, "never-sent", &f.owner).await, absent());
        // The key belongs to its command, principal and workspace: nobody else learns of it.
        assert_eq!(f.status(Cancel, "answer-key", &f.owner).await, absent());
        assert_eq!(f.status(Answer, "answer-key", &caller("other")).await, absent());
        assert_eq!(f.run.of_type("human.answered").len(), 1);
    });
}

#[test]
fn refuses_an_answer_to_a_question_that_changed_and_spends_no_key_on_it() {
    local(async {
        let f = fixture();
        let shown = |revision: &str| OperatorAnswerCommand {
            presentation_revision: Some(revision.to_owned()),
            ..approve()
        };
        let stale = shown("pr1_shown-before-it-was-asked-again");
        assert_eq!(code(f.answer(&stale, "stale-key").await), "INPUT_STALE");
        assert_eq!(
            f.status(OperatorCommandKind::Answer, "stale-key", &f.owner).await,
            absent()
        );
        let current = shown(&presentation_revision(&f.run.request()));
        let answered = f.answer(&current, "stale-key").await.unwrap();
        assert_eq!(answered["result"], recorded());
        // Another key for a question that has its answer.
        assert_eq!(code(f.answer(&current, "later").await), "INPUT_ANSWERED");
        let elsewhere = OperatorAnswerCommand {
            step_run_id: "step_2".into(),
            ..approve()
        };
        assert_eq!(code(f.answer(&elsewhere, "elsewhere").await), "RUN_STATE");
    });
}

#[test]
fn a_revision_is_the_identity_of_a_question_and_when_it_was_asked() {
    let request = Run::parked().request();
    // `presentationRevision` of the same request in TypeScript.
    assert_eq!(
        presentation_revision(&request),
        "pr1_c87d2f4f9076cfb4b45d7922c6aec29765488cfa"
    );
    let asked_again = HumanInputRequest {
        requested_at: "2026-07-01T00:00:05.000Z".into(),
        ..request.clone()
    };
    assert_ne!(presentation_revision(&asked_again), presentation_revision(&request));
}

#[test]
fn checks_the_credential_under_the_lease_and_lets_the_principal_finish_later() {
    local(async {
        let f = fixture();
        f.run.revoke_under_lease.replace(Some(f.owner.allowed.clone()));
        let refusal = f.answer(&approve(), "revoke-race").await.unwrap_err();
        assert_eq!(refusal.message(), "credential revoked");
        assert!(f.run.of_type("human.answered").is_empty());
        // The bound claim has no outcome. The same principal's other credential sees it pending,
        // and finishes it with the same command.
        let spare = caller("owner");
        let pending = f.status(OperatorCommandKind::Answer, "revoke-race", &spare).await;
        assert_eq!(pending["state"], "in-progress");
        let answered = f.answer_as(&spare, &approve(), "revoke-race").await.unwrap();
        assert_eq!(answered, receipt(&answered["operationId"], true, recorded()));
        assert_eq!(f.run.of_type("human.answered").len(), 1);
    });
}

#[test]
fn recovers_a_stop_before_the_answer_by_applying_it_once() {
    local(async {
        let f = fixture();
        f.run.stop_before.set(Some("human.answered"));
        f.answer(&approve(), "crash-before").await.unwrap_err();
        assert!(f.run.of_type("human.answered").is_empty());
        let answered = f.answer(&approve(), "crash-before").await.unwrap();
        assert_eq!(answered, receipt(&answered["operationId"], true, recorded()));
        assert_eq!(f.run.of_type("human.answered").len(), 1);
    });
}

#[test]
fn recovers_a_stop_after_the_answer_without_answering_again() {
    local(async {
        let f = fixture();
        f.stop_before_receipt(RetryOperationKind::InputAnswer);
        f.answer(&approve(), "crash-after").await.unwrap_err();
        // The reply was lost. The lookup says that nothing is recorded yet, and never finishes it.
        for _ in 0..2 {
            let pending = f.status(OperatorCommandKind::Answer, "crash-after", &f.owner).await;
            assert_eq!(pending["state"], "in-progress");
        }
        let answered = f.answer(&approve(), "crash-after").await.unwrap();
        assert_eq!(answered, receipt(&answered["operationId"], true, recorded()));
        let answers = f.run.of_type("human.answered");
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0]["commandId"], answered["operationId"]);
    });
}

#[test]
fn cancels_once_under_a_key_and_says_when_the_run_had_already_ended() {
    local(async {
        let f = fixture();
        let first = f.cancel("cancel-key").await.unwrap();
        let id = &first["operationId"];
        let cancelled = ended("cancelled", "cancelled");
        assert_eq!(first, receipt(id, false, cancelled.clone()));
        assert_eq!(&f.run.of_type("run.cancelled")[0]["commandId"], id);
        assert_eq!(f.cancel("cancel-key").await.unwrap(), receipt(id, true, cancelled));
        assert_eq!(
            code(f.cancel_for(Some("Different"), "cancel-key").await),
            "RETRY_CONFLICT"
        );
        let again = f.cancel("cancel-again").await.unwrap();
        assert_eq!(again["result"], ended("ended", "cancelled"));
        assert_eq!(f.run.of_type("run.cancelled").len(), 1);
    });
}

#[test]
fn recovers_a_cancel_that_stopped_before_its_marker_by_cancelling_once() {
    local(async {
        let f = fixture();
        f.run.stop_before.set(Some("run.cancelled"));
        f.cancel("before").await.unwrap_err();
        let pending = f.status(OperatorCommandKind::Cancel, "before", &f.owner).await;
        assert_eq!(pending["state"], "in-progress");
        let cancelled = f.cancel("before").await.unwrap();
        let id = &cancelled["operationId"];
        assert_eq!(cancelled, receipt(id, true, ended("cancelled", "cancelled")));
        let markers = f.run.of_type("run.cancelled");
        assert_eq!((markers.len(), &markers[0]["commandId"]), (1, id));
    });
}

#[test]
fn recovers_a_cancel_that_stopped_after_its_marker_without_cancelling_again() {
    local(async {
        let f = fixture();
        f.stop_before_receipt(RetryOperationKind::RunCancel);
        f.cancel("after").await.unwrap_err();
        assert_eq!(f.run.cancels_asked.get(), 1);
        let cancelled = f.cancel("after").await.unwrap();
        // Found by its marker: the original outcome, and no second cancel.
        assert_eq!(cancelled["result"], ended("cancelled", "cancelled"));
        assert_eq!(cancelled["operationId"], f.run.of_type("run.cancelled")[0]["commandId"]);
        assert_eq!(f.run.cancels_asked.get(), 1);
    });
}

#[test]
fn says_unknown_when_an_interrupted_cancels_run_ended_without_its_marker() {
    local(async {
        let f = fixture();
        f.run.stop_before.set(Some("run.cancelled"));
        f.cancel("unknown").await.unwrap_err();
        // Someone else ends the run before the retry.
        f.run.append("run.cancelled", json!({})).unwrap();
        let answer = f.cancel("unknown").await.unwrap();
        assert_eq!(answer["result"], ended("unknown", "cancelled"));
        assert_eq!(f.run.cancels_asked.get(), 1);
    });
}

#[test]
fn checks_the_cancels_credential_under_the_lease() {
    local(async {
        let f = fixture();
        f.run.revoke_under_lease.replace(Some(f.owner.allowed.clone()));
        let refusal = f.cancel("revoked").await.unwrap_err();
        assert_eq!(refusal.message(), "credential revoked");
        assert!(f.run.of_type("run.cancelled").is_empty());
        f.owner.allowed.set(true);
        let cancelled = f.cancel("revoked").await.unwrap();
        assert_eq!(cancelled["result"], ended("cancelled", "cancelled"));
    });
}
