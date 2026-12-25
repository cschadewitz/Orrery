//! Asking a person, from packages/engine/src/human-input.ts.
//!
//! [`HumanInputPort`] is how the engine asks a person something: gate decisions, `ask`
//! permissions, free questions. Implementations: auto (tests and demos), pausing (the run is
//! parked in its event log until `orrery answer` records an answer and resumes it), a prompt on
//! the command line, and [`LiveHumanInput`](crate::live_input::LiveHumanInput).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{
    AbortController, AbortSignal, Clock, ErrorCode, JsonObject, LocalBoxFuture, OrreryError, Promise, Result, Work,
    json,
};
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_model::{HumanAnswered, HumanRequested, HumanRequestedAgent, StepWaiting};

pub use orrery_model::HumanRequestedKind as HumanInputKind;

use crate::live_input::{LiveInputBinding, LiveInputOwner};
use crate::model::{ElicitationForm, EventDraft, GateOption, OrreryEvent, OrreryEventPayload};

/// `Pick<PermissionOption, "optionId" | "kind">`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionChoice {
    pub option_id: String,
    pub kind: String,
}

/// What `human.requested` published: the same text with sensitive launch values withheld.
#[derive(Clone, Debug, PartialEq)]
pub struct HumanInputPresentation {
    pub question: String,
    pub options: Vec<GateOption>,
    pub context: JsonObject,
}

/// One question. The cells are the fields the TypeScript writes after the query was made.
#[derive(Clone)]
pub struct HumanInputQuery {
    pub run_id: String,
    pub step_run_id: String,
    pub request_id: String,
    pub kind: HumanInputKind,
    pub question: String,
    /// Answer with the `id`, which is what is recorded and what the next attempt compares
    /// against, and show the `label`.
    pub options: Vec<GateOption>,
    /// Trusted original ACP id and kind pairs, in offered order. Runtime only: supplied by the
    /// agent permission callback, never reconstructed from gate presentation or persisted or client
    /// context. Missing metadata cannot authorize ACP forwarding.
    pub permission_options: Option<Vec<PermissionChoice>>,
    /// An agent's question (#1133, #1169): the form its answer must fit, checked where the answer
    /// is accepted. Runtime only like `permission_options`; the same form is in `context` for
    /// readers, but this one is the authority. Such a question holds the agent's turn open like a
    /// permission ask does, so it never parks a run and nobody answers it on a person's behalf.
    pub elicitation: Option<ElicitationForm>,
    /// Only a person may answer this (#2443: going on past a turn limit). Runtime only: an unattended
    /// port leaves it unanswered instead of taking an option.
    pub needs_person: bool,
    pub context: JsonObject,
    /// A port that shows the question to a person shows this, as `orrery answer` and the app do;
    /// ids and the order of `options` are unchanged. `None` until the request is published.
    pub presentation: RefCell<Option<HumanInputPresentation>>,
    /// Fires when the run is cancelled while the question is still open. Ports that park questions
    /// (a queue, a chat thread, a web UI) should drop the request and reject with `CANCELLED`; the
    /// engine stops waiting either way.
    pub signal: Option<AbortSignal>,
    /// The note a person's live answer carried (#1122), set by the port that accepted it just
    /// before the answer is delivered. Runtime only: the recorded answer event carries the note,
    /// and nothing here is emitted.
    pub answer_note: RefCell<Option<String>>,
    /// In-process lifetime and ownership; never persisted or accepted from a client.
    pub live: RefCell<Option<LiveInputBinding>>,
    /// Runtime only, never emitted: called with the note a person wrote beside a live answer,
    /// before the answer is delivered, so a session can hand the agent the reason (#1174).
    pub on_note: Option<Rc<dyn Fn(&str)>>,
}

impl HumanInputQuery {
    /// Whether answering this query delivers to a live agent turn.
    pub fn held_by_agent_turn(&self) -> bool {
        held_by_agent_turn(self.kind, self.elicitation.as_ref())
    }
}

/// The chosen option or the free text; `None` is "no answer".
pub type HumanAnswer = Promise<Result<Option<String>>>;

/// Where a question goes.
pub trait HumanInputPort {
    /// Ask. The port has registered the question when this returns, so an answer that comes in
    /// right after it finds it. The outer error is one from before anything was registered.
    fn ask(&self, query: Rc<HumanInputQuery>) -> Result<HumanAnswer>;

    /// Whether this port records `human.answered` itself. A live port records acceptance under the
    /// interpreter's lease before delivering it.
    fn records_answer(&self, _query: &HumanInputQuery) -> bool {
        false
    }
}

/// Attached to a `HUMAN_INPUT_PENDING` error, which a port gives when it cannot answer in this
/// process. The orchestrator turns it into `run.paused`; the request stays pending in the run state
/// until `Orchestrator::answer` appends `human.answered` and the run is resumed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HumanInputPending {
    pub request_id: String,
    pub step_run_id: String,
    pub question: String,
}

impl HumanInputPending {
    pub fn error(query: &HumanInputQuery) -> OrreryError {
        let details = json!({ "requestId": query.request_id, "stepRunId": query.step_run_id });
        OrreryError::new(
            ErrorCode::HumanInputPending,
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

/// `humanInputCancelled`: the error a port should reject with once `query.signal` has fired.
pub fn human_input_cancelled(signal: Option<&AbortSignal>) -> OrreryError {
    let reason = signal.and_then(AbortSignal::reason);
    OrreryError::new(
        ErrorCode::Cancelled,
        reason.map_or_else(|| "cancelled".to_owned(), |reason| reason.to_js_string()),
    )
}

/// `isHumanInputPending`.
pub fn is_human_input_pending(error: &OrreryError) -> bool {
    error.is(ErrorCode::HumanInputPending)
}

/// Whether answering is delivering to a live agent turn rather than recording a durable gate: a
/// permission ask, or an agent's question (#1133). Neither can park a run, because the turn waiting
/// on it does not outlive the session.
pub fn held_by_agent_turn(kind: HumanInputKind, elicitation: Option<&ElicitationForm>) -> bool {
    kind == HumanInputKind::Permission || elicitation.is_some()
}

struct AutoHumanInput {
    option: Option<String>,
}

impl HumanInputPort for AutoHumanInput {
    fn ask(&self, query: Rc<HumanInputQuery>) -> Result<HumanAnswer> {
        let answer = if query.elicitation.is_some() || query.needs_person {
            // An agent's question is a person's to answer: an unattended run has nobody to ask (#1133).
            None
        } else if query.kind != HumanInputKind::Permission {
            let first = || query.options.first().map(|option| option.id.clone());
            self.option.clone().or_else(first)
        } else {
            let offered = |option: &String| query.options.iter().any(|offered| offered.id == *option);
            self.option.clone().filter(offered)
        };
        Ok(Promise::resolved(Ok(answer)))
    }
}

/// `autoHumanInput`: always answers with `option`, or the first option's id.
///
/// With one exception, and it is the point of #140: a **permission** ask is not answered by taking
/// the first option. The options on a permission request are the agent's own, in the agent's order,
/// and the first of them is conventionally "allow once", so picking it would turn every `ask` in an
/// unattended run back into an `allow`, silently, which is exactly what the conservative default
/// exists to stop. An unattended run has nobody to ask, so the ask is refused (`None`, a `cancelled`
/// outcome: the tool call fails, the run does not). A sandbox that really does want blanket approval
/// names the option it means (`humanInput: { mode: auto, option: allow }`) and gets it when the
/// agent offers that id, or, better, says `permissions: { default: allow }` and is never asked in
/// the first place.
pub fn auto_human_input(option: Option<String>) -> Rc<dyn HumanInputPort> {
    Rc::new(AutoHumanInput { option })
}

struct AbortableHumanInput {
    port: Rc<dyn HumanInputPort>,
    signal: AbortSignal,
}

impl HumanInputPort for AbortableHumanInput {
    fn records_answer(&self, query: &HumanInputQuery) -> bool {
        self.port.records_answer(query)
    }

    fn ask(&self, query: Rc<HumanInputQuery>) -> Result<HumanAnswer> {
        if self.signal.aborted() {
            return Ok(Promise::resolved(Err(human_input_cancelled(Some(&self.signal)))));
        }
        let asked = self.port.ask(Rc::new(HumanInputQuery {
            signal: Some(self.signal.clone()),
            ..HumanInputQuery::clone(&query)
        }));
        let answer = match asked {
            Ok(answer) => answer,
            Err(error) => return Ok(Promise::resolved(Err(error))),
        };
        let signal = self.signal.clone();
        Ok(Promise::spawn(async move {
            match signal.race(answer).await {
                Ok(answer) => answer,
                Err(_) => Err(human_input_cancelled(Some(&signal))),
            }
        }))
    }
}

/// `abortableHumanInput`: wraps a port so that an ask rejects with `CANCELLED` as soon as `signal`
/// fires, even if the underlying port never settles. The signal is also forwarded on the query so
/// cooperative ports can clean up.
pub fn abortable_human_input(port: Rc<dyn HumanInputPort>, signal: AbortSignal) -> Rc<dyn HumanInputPort> {
    Rc::new(AbortableHumanInput { port, signal })
}

/// Persisted wait: decisions and questions park the run (see [`HumanInputPending`]) so that any
/// process with access to the store can answer later with `orrery answer <requestId> <option>`.
/// Nothing stays live in this process, so `query.signal` is irrelevant here: cancelling a parked run
/// is an event-log operation. Agent `ask` permissions cannot outlive the agent session that raised
/// them, so they are cancelled instead.
pub struct PausingHumanInput;

impl HumanInputPort for PausingHumanInput {
    fn ask(&self, query: Rc<HumanInputQuery>) -> Result<HumanAnswer> {
        let answer = if query.held_by_agent_turn() {
            Ok(None)
        } else {
            Err(HumanInputPending::error(&query))
        };
        Ok(Promise::resolved(answer))
    }
}

/// Called with the question at one point of the protocol.
pub type OnQuery<'a> = Box<dyn Fn(Rc<HumanInputQuery>) -> LocalBoxFuture<'a, Result<()>> + 'a>;

/// Records an event of the run that asks.
pub type EmitEvent<'a> = Box<dyn Fn(EventDraft) -> LocalBoxFuture<'a, Result<OrreryEvent>> + 'a>;

/// What [`ask_human_input`] asks, and whom it tells. Make one with [`AskHumanInput::new`].
pub struct AskHumanInput<'a> {
    pub port: Rc<dyn HumanInputPort>,
    pub emit: EmitEvent<'a>,
    pub clock: Rc<dyn Clock>,
    pub run_id: String,
    pub step_run_id: String,
    pub kind: HumanInputKind,
    pub question: String,
    pub options: Vec<GateOption>,
    /// Original permission semantics for in-process ports only; excluded from emitted payloads.
    pub permission_options: Option<Vec<PermissionChoice>>,
    /// An agent question's form (#1133), runtime only; its readable copy goes in `context`.
    pub elicitation: Option<ElicitationForm>,
    /// See [`HumanInputQuery::needs_person`].
    pub needs_person: bool,
    /// The agent whose turn this ask is holding open, recorded on `human.requested` so an attention
    /// card can name it (#248). Only the permission path has one: a workflow gate is nobody's agent.
    pub agent: Option<HumanRequestedAgent>,
    pub context: JsonObject,
    pub live: Option<LiveInputBinding>,
    /// Runs between the two opening events (the permission path counts the ask there).
    pub on_requested: Option<OnQuery<'a>>,
    /// Runs after the port settles, including when it fails, which is how a pausing port parks the
    /// run ([`HumanInputPending`]) or a cancelled run aborts the wait.
    pub on_settled: Option<OnQuery<'a>>,
    /// Told the note a delivered answer carried, if any, before the answer is returned (#1122).
    pub on_answer_note: Option<Rc<dyn Fn(&str)>>,
    /// See [`HumanInputQuery::on_note`].
    pub on_note: Option<Rc<dyn Fn(&str)>>,
}

impl<'a> AskHumanInput<'a> {
    pub fn new(
        port: Rc<dyn HumanInputPort>,
        emit: impl Fn(EventDraft) -> LocalBoxFuture<'a, Result<OrreryEvent>> + 'a,
        clock: Rc<dyn Clock>,
        (run_id, step_run_id): (&str, &str),
        kind: HumanInputKind,
        question: impl Into<String>,
    ) -> Self {
        AskHumanInput {
            port,
            emit: Box::new(emit),
            clock,
            run_id: run_id.to_owned(),
            step_run_id: step_run_id.to_owned(),
            kind,
            question: question.into(),
            options: Vec::new(),
            permission_options: None,
            elicitation: None,
            needs_person: false,
            agent: None,
            context: JsonObject::new(),
            live: None,
            on_requested: None,
            on_settled: None,
            on_answer_note: None,
            on_note: None,
        }
    }
}

/// Fences acceptance until both opening events are durable.
struct PublishedOwner {
    owner: Rc<dyn LiveInputOwner>,
    published: Promise<Result<()>>,
}

#[async_trait(?Send)]
impl LiveInputOwner for PublishedOwner {
    async fn with_ownership(&self, operation: Work<'_>) -> Result<()> {
        self.published.clone().await?;
        self.owner.with_ownership(operation).await
    }
    async fn emit_owned(&self, event: EventDraft) -> Result<OrreryEvent> {
        self.owner.emit_owned(event).await
    }
}

/// `askHumanInput`: the full human-input protocol for one question. It mints a request id,
/// announces it (`human.requested`), parks the step on it (`step.waiting`), asks the port, and
/// records the answer (`human.answered`). Gates, human decisions and agent `ask` permissions all go
/// through here so the facade and the CLI see the same event sequence whoever asked.
pub async fn ask_human_input(options: AskHumanInput<'_>) -> Result<Option<String>> {
    let now = u64::try_from(options.clock.now()).unwrap_or_default();
    let query = Rc::new(HumanInputQuery {
        run_id: options.run_id.clone(),
        step_run_id: options.step_run_id.clone(),
        request_id: new_id_at(IdPrefix::HumanInput, now),
        kind: options.kind,
        question: options.question.clone(),
        options: options.options.clone(),
        permission_options: options.permission_options.clone(),
        elicitation: options.elicitation.clone(),
        needs_person: options.needs_person,
        context: options.context.clone(),
        presentation: RefCell::default(),
        signal: None,
        answer_note: RefCell::default(),
        live: RefCell::new(options.live.clone()),
        on_note: options.on_note.clone(),
    });
    // Register before publishing input.opened, but fence acceptance until both opening events are
    // durable. A subscriber can immediately read and answer without seeing an "expired" callback or
    // recording human.answered before human.requested.
    let (published, publish) = Promise::with_resolver();
    let opening = AbortController::new();
    let waiting = if let Some(live) = options.live.clone().filter(|_| options.port.records_answer(&query)) {
        *query.live.borrow_mut() = Some(LiveInputBinding {
            signal: AbortSignal::any([&live.signal, &opening.signal()]),
            owner: Rc::new(PublishedOwner {
                owner: live.owner,
                published,
            }),
            identity: live.identity,
        });
        Some(options.port.ask(query.clone())?)
    } else {
        None
    };
    let requested = Cell::new(false);
    let asked = async {
        let mut request = HumanRequested::new(
            options.step_run_id.clone(),
            query.request_id.clone(),
            query.kind,
            query.question.clone(),
        );
        request.options.clone_from(&query.options);
        request.agent.clone_from(&options.agent);
        request.context = query.context.clone().into_iter().collect();
        request.live_decision = options.live.as_ref().map(|live| live.identity.clone());
        let event = (options.emit)(request.into()).await?;
        requested.set(true);
        if let OrreryEventPayload::HumanRequested(seen) = event.payload
            && seen.request_id == query.request_id
        {
            *query.presentation.borrow_mut() = Some(HumanInputPresentation {
                question: seen.question,
                options: seen.options,
                context: seen.context.into_iter().collect(),
            });
        }
        if let Some(on_requested) = &options.on_requested {
            on_requested(query.clone()).await?;
        }
        let mut parked = StepWaiting::new(options.step_run_id.clone(), "human-input".to_owned());
        parked.detail = Some(query.request_id.clone());
        (options.emit)(parked.into()).await?;
        publish.resolve(Ok(()));
        let answer = match waiting {
            Some(waiting) => waiting.await?,
            None => options.port.ask(query.clone())?.await?,
        };
        if !options.port.records_answer(&query) {
            let text = answer.clone().unwrap_or_default();
            let answered = HumanAnswered::new(options.step_run_id.clone(), query.request_id.clone(), text);
            (options.emit)(answered.into()).await?;
        }
        let note = query.answer_note.borrow().clone().filter(|note| !note.is_empty());
        if let (Some(_), Some(note), Some(on_answer_note)) = (&answer, note, &options.on_answer_note) {
            on_answer_note(&note);
        }
        Ok(answer)
    };
    let outcome: Result<Option<String>> = asked.await;
    if let Err(error) = &outcome {
        publish.resolve(Err(error.clone()));
        opening.abort("input opening failed");
    }
    if let Some(on_settled) = options.on_settled.as_ref().filter(|_| requested.get()) {
        on_settled(query.clone()).await?;
    }
    outcome
}

#[cfg(test)]
mod tests;
