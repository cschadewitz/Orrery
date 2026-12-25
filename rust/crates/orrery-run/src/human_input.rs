//! Asking a person, from packages/engine/src/human-input.ts.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, JsonObject, OrreryError, Result};

use crate::live_input::LiveInputBinding;
use crate::model::{ElicitationForm, GateOption};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HumanInputKind {
    Decision,
    Permission,
    Question,
}

impl HumanInputKind {
    pub fn as_str(self) -> &'static str {
        match self {
            HumanInputKind::Decision => "decision",
            HumanInputKind::Permission => "permission",
            HumanInputKind::Question => "question",
        }
    }
}

/// `Pick<PermissionOption, "optionId" | "kind">`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionChoice {
    pub option_id: String,
    pub kind: String,
}

/// What a remote reader is shown in place of the query's own text, once the event is recorded.
#[derive(Clone, Debug)]
pub struct HumanInputPresentation {
    pub question: String,
    pub options: Vec<GateOption>,
    pub context: JsonObject,
}

/// One question. It is passed as `Rc<HumanInputQuery>` because the live input keeps the query it
/// was asked with and compares by identity (`Rc::ptr_eq`). The cells are the fields the
/// TypeScript writes after the query was made.
#[derive(Clone)]
pub struct HumanInputQuery {
    pub run_id: String,
    pub step_run_id: String,
    pub request_id: String,
    pub kind: HumanInputKind,
    pub question: String,
    pub options: Vec<GateOption>,
    pub permission_options: Option<Vec<PermissionChoice>>,
    pub elicitation: Option<ElicitationForm>,
    pub context: JsonObject,
    pub presentation: RefCell<Option<HumanInputPresentation>>,
    pub signal: Option<AbortSignal>,
    /// The note a person wrote beside the answer, set by the port that took the answer.
    pub answer_note: RefCell<Option<String>>,
    pub live: RefCell<Option<LiveInputBinding>>,
    pub on_note: Option<Rc<dyn Fn(&str)>>,
}

/// Where a question goes. `None` is "no answer": nobody chose an option.
#[async_trait(?Send)]
pub trait HumanInputPort {
    async fn ask(&self, query: Rc<HumanInputQuery>) -> Result<Option<String>>;

    /// Whether this port records `human.answered` itself, so the asker must not.
    fn records_answer(&self, _query: &HumanInputQuery) -> bool {
        false
    }
}

/// Attached to a `HUMAN_INPUT_PENDING` error: the run pauses on this question.
/// TypeScript: `class HumanInputPending extends OrreryError`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HumanInputPending {
    pub request_id: String,
    pub step_run_id: String,
    pub question: String,
}

impl HumanInputPending {
    pub fn error(query: &HumanInputQuery) -> OrreryError {
        let details = orrery_base::json!({ "requestId": query.request_id, "stepRunId": query.step_run_id });
        OrreryError::new(
            "HUMAN_INPUT_PENDING",
            format!("waiting for a human: {}", query.question),
        )
        .with_details(details)
        .attach(HumanInputPending {
            request_id: query.request_id.clone(),
            step_run_id: query.step_run_id.clone(),
            question: query.question.clone(),
        })
    }
}

/// `humanInputCancelled`.
pub fn human_input_cancelled(signal: Option<&AbortSignal>) -> OrreryError {
    let reason = signal.and_then(AbortSignal::reason);
    OrreryError::new(
        "CANCELLED",
        reason.map_or_else(|| "cancelled".to_owned(), |reason| reason.to_js_string()),
    )
}

/// `isHumanInputPending`.
pub fn is_human_input_pending(error: &OrreryError) -> bool {
    error.is(orrery_base::ErrorCode::HumanInputPending)
}

/// Whether the agent's turn waits for this answer, so the run cannot pause on it.
pub fn held_by_agent_turn(kind: HumanInputKind, elicitation: Option<&ElicitationForm>) -> bool {
    kind == HumanInputKind::Permission || elicitation.is_some()
}

/// `autoHumanInput(option)`: answers without asking. Never grants a permission it was not told to.
pub fn auto_human_input(_option: Option<String>) -> Rc<dyn HumanInputPort> {
    todo!("ENGINE: autoHumanInput")
}

/// `abortableHumanInput(port, signal)`.
pub fn abortable_human_input(_port: Rc<dyn HumanInputPort>, _signal: AbortSignal) -> Rc<dyn HumanInputPort> {
    todo!("ENGINE: abortableHumanInput")
}

/// `PausingHumanInput`: every question pauses the run, except one an agent's turn waits on.
pub struct PausingHumanInput;

#[async_trait(?Send)]
impl HumanInputPort for PausingHumanInput {
    async fn ask(&self, query: Rc<HumanInputQuery>) -> Result<Option<String>> {
        if held_by_agent_turn(query.kind, query.elicitation.as_ref()) {
            return Ok(None);
        }
        Err(HumanInputPending::error(&query))
    }
}
