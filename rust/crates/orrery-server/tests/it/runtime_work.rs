//! What the suites about maintenance ask of a daemon that an updater wants to replace, and how they read
//! its answers.

use std::cell::RefCell;
use std::fmt::Debug;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::ownership::OwnershipStore;
use orrery_base::{AbortSignal, Json, JsonObject, Result, Work, json};
use orrery_js::json::from_value;
use orrery_model::submission::{
    DirectAdmissionAuthority, DirectAdmissionCommand, RunAdmissionVerifier, SubmissionAuthority,
};
use orrery_model::{GateOption, HumanInputLiveIdentity, MutationActor, OrreryEvent, SubmissionCommand};
use orrery_run::human_input::{HumanAnswer, HumanInputKind, HumanInputPort as _, HumanInputQuery};
use orrery_run::live_input::LiveExecution as _;
use orrery_run::live_input::{LiveAnswerAuthority, LiveDecisionTarget, LiveInputBinding, LiveInputOwner};
use orrery_run::model::EventDraft;

use super::runtime_fixture::Fixture;
use super::watched_stores::Barrier;

#[track_caller]
pub fn assert_ok(response: &Json) {
    assert_eq!(response["ok"], json!(true), "{response:?}");
}

#[track_caller]
pub fn assert_refused(response: &Json) {
    assert_eq!(response["ok"], json!(false), "{response:?}");
}

#[track_caller]
pub fn assert_outcome(response: &Json, outcome: &str) {
    assert_ok(response);
    assert_eq!(response["result"]["outcome"], json!(outcome), "{response:?}");
}

#[track_caller]
pub fn assert_closed<T: Debug>(answer: Result<T>) {
    let refused = answer.unwrap_err();
    assert!(refused.message().contains("closed"), "{refused:?}");
}

pub async fn start(f: &Fixture) -> Json {
    f.call("runs.start", json!({ "workflowId": "flow" })).await
}

pub fn owner_of(f: &Fixture) -> MutationActor {
    MutationActor {
        principal_id: "runtime-owner".to_owned(),
        credential_id: Some(f.owner.credential.id.clone()),
        via: None,
    }
}

/// The owner, who may admit anything.
pub struct Admitting {
    workspace_id: String,
    actor: MutationActor,
    ownership: OwnershipStore,
}

#[async_trait(?Send)]
impl DirectAdmissionAuthority for Admitting {
    fn workspace_id(&self) -> &str {
        &self.workspace_id
    }
    fn actor(&self) -> &MutationActor {
        &self.actor
    }
    async fn authorize(&self, _: &DirectAdmissionCommand) -> Result<()> {
        Ok(())
    }
    async fn on_run_admitted(&self, run_id: &str) -> Result<()> {
        self.ownership.record(run_id, "runtime-owner")?;
        self.ownership.flush(run_id).await
    }
    fn verifier(&self) -> Option<&dyn RunAdmissionVerifier> {
        Some(self)
    }
}

#[async_trait(?Send)]
impl SubmissionAuthority for Admitting {
    fn workspace_id(&self) -> &str {
        &self.workspace_id
    }
    fn actor(&self) -> &MutationActor {
        &self.actor
    }
    async fn authorize(&self, _: &SubmissionCommand) -> Result<()> {
        Ok(())
    }
    async fn on_run_admitted(&self, run_id: &str) -> Result<()> {
        DirectAdmissionAuthority::on_run_admitted(self, run_id).await
    }
    fn verifier(&self) -> Option<&dyn RunAdmissionVerifier> {
        Some(self)
    }
}

#[async_trait(?Send)]
impl RunAdmissionVerifier for Admitting {
    async fn verify_run_admitted(&self, run_id: &str) -> Result<()> {
        self.ownership.verify(run_id, "runtime-owner").await
    }
}

pub fn admitting(f: &Fixture) -> Admitting {
    Admitting {
        workspace_id: f.identity.workspace_id.clone(),
        actor: owner_of(f),
        ownership: f.ownership.clone(),
    }
}

/// The run of a callback that nothing else drives: keeps what is emitted through it.
#[derive(Default)]
pub struct Callback {
    pub emitted: RefCell<Vec<EventDraft>>,
}

#[async_trait(?Send)]
impl LiveInputOwner for Callback {
    async fn with_ownership(&self, operation: Work<'_>) -> Result<()> {
        operation().await
    }
    async fn emit_owned(&self, event: EventDraft) -> Result<OrreryEvent> {
        self.emitted.borrow_mut().push(event);
        let event = json!({
            "id": "event", "seq": 0, "runId": "synthetic", "at": "2026-01-01T00:00:00.000Z",
            "type": "run.started", "payload": {},
        });
        Ok(from_value(event).unwrap())
    }
}

/// A permission question of an agent's turn that lives as long as `signal` does.
pub fn ask(f: &Fixture, run_id: &str, signal: AbortSignal, owner: &Rc<Callback>) -> (LiveDecisionTarget, HumanAnswer) {
    let identity = json!({
        "instanceId": f.identity.instance_id,
        "sessionId": "session",
        "turnId": "turn",
        "invocationId": "invocation",
    });
    let identity: HumanInputLiveIdentity = from_value(identity).unwrap();
    let target = LiveDecisionTarget {
        identity: identity.clone(),
        run_id: run_id.to_owned(),
        step_run_id: "step".to_owned(),
        request_id: "permission".to_owned(),
    };
    let asked = f.runtime.port().ask(Rc::new(HumanInputQuery {
        run_id: target.run_id.clone(),
        step_run_id: target.step_run_id.clone(),
        request_id: target.request_id.clone(),
        kind: HumanInputKind::Permission,
        question: "Continue?".to_owned(),
        options: vec![GateOption::new("allow".to_owned(), "Allow".to_owned())],
        permission_options: None,
        elicitation: None,
        needs_person: false,
        context: JsonObject::new(),
        presentation: RefCell::default(),
        signal: None,
        answer_note: RefCell::default(),
        live: RefCell::new(Some(LiveInputBinding {
            identity,
            signal,
            owner: owner.clone(),
        })),
        on_note: None,
    }));
    (target, asked.unwrap())
}

/// Lets the owner answer once `done` is released.
pub struct Answering {
    actor: MutationActor,
    pub entered: Barrier,
    pub done: Barrier,
}

#[async_trait(?Send)]
impl LiveAnswerAuthority for Answering {
    fn actor(&self) -> &MutationActor {
        &self.actor
    }
    async fn authorize(&self, _: &LiveDecisionTarget, _: bool) -> Result<()> {
        self.entered.release();
        self.done.passed().await;
        Ok(())
    }
}

pub fn answering() -> Answering {
    Answering {
        actor: MutationActor::new("runtime-owner".to_owned()),
        entered: Barrier::default(),
        done: Barrier::default(),
    }
}
