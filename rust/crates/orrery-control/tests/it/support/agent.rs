//! Agent steps whose turns a test plays. What a session's asks go through on their way to a person is
//! done as `openSession` of packages/engine/src/orchestrator.ts wires it.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{
    AbortController, AbortSignal, ErrorCode, JsonObject, LocalBoxFuture, OrreryError, Result, Work, json,
};
use orrery_model::elicitation::{ElicitationAnswer, parse_elicitation_answer};
use orrery_model::*;
use orrery_run::human_input::{AskHumanInput, HumanInputKind, PermissionChoice, ask_human_input};
use orrery_run::live_input::{LiveDecisionIdentity, LiveExecution, LiveInputBinding, LiveInputOwner};
use orrery_run::live_sessions::{EmitOwn, LiveSessionEntry, LiveSessions};
use orrery_run::model::{AgentSession, EventDraft};
use orrery_run::run_context::RunContext;
use orrery_run::step::{NodeExecutor, StepContext, StepOutcome};
use orrery_sys::crypto::random_uuid;

/// What the orchestrator gives a step for its session, among the step's services.
pub struct Held {
    pub live: Option<Rc<dyn LiveExecution>>,
    pub sessions: Rc<LiveSessions>,
}

/// The run as the owner of a question, while its execution authority holds.
struct Owned {
    run: Rc<RunContext>,
    live: Rc<dyn LiveExecution>,
}

#[async_trait(?Send)]
impl LiveInputOwner for Owned {
    async fn with_ownership(&self, operation: Work<'_>) -> Result<()> {
        let checked = async || {
            if self.live.execution_signal(&self.run.id).aborted() {
                return Err(
                    OrreryError::new(ErrorCode::RunState, "live execution authority expired")
                        .with_details(json!({ "liveInputState": "expired" })),
                );
            }
            operation().await
        };
        RunContext::with_ownership(&self.run, checked).await
    }
    async fn emit_owned(&self, event: EventDraft) -> Result<OrreryEvent> {
        RunContext::emit_owned(&self.run, event).await
    }
}

/// One turn of an agent's session, in the step that opened it.
pub struct Turn {
    ctx: Rc<dyn StepContext>,
    held: Rc<Held>,
    pub session_id: String,
    ended: AbortController,
}

impl Turn {
    fn run(&self) -> &Rc<RunContext> {
        self.ctx.run()
    }

    fn ask(&self, kind: HumanInputKind, question: &str) -> AskHumanInput<'static> {
        let live = self.held.live.clone().map(|live| {
            let signals = [
                self.run().abort.signal(),
                self.ended.signal(),
                live.execution_signal(&self.run().id),
            ];
            let binding = LiveInputBinding {
                identity: LiveDecisionIdentity {
                    instance_id: live.port().instance_id().to_owned(),
                    session_id: self.session_id.clone(),
                    turn_id: format!("{}-turn", self.session_id),
                    invocation_id: format!("invocation-{}", random_uuid()),
                },
                signal: AbortSignal::any(signals.iter()),
                owner: Rc::new(Owned {
                    run: self.run().clone(),
                    live: live.clone(),
                }),
            };
            (live, binding)
        });
        let port = match &live {
            Some((live, _)) => live.port().clone(),
            None => self.ctx.human_input().clone(),
        };
        let run = self.run().clone();
        let emit = move |event| -> LocalBoxFuture<'static, Result<OrreryEvent>> {
            let run = run.clone();
            Box::pin(async move { run.emit(event).await })
        };
        let step = self.ctx.step_id().to_owned();
        let (run, step_run_id) = (self.run().clone(), step.clone());
        let mut ask = AskHumanInput::new(
            port,
            emit,
            self.ctx.clock().clone(),
            (&self.run().id, &step),
            kind,
            question,
        );
        ask.live = live.map(|(_, binding)| binding);
        // The agent's turn is still in flight.
        ask.on_settled = Some(Box::new(move |_| {
            let (run, step_run_id) = (run.clone(), step_run_id.clone());
            Box::pin(async move {
                let waiting = StepWaiting::new(step_run_id, "agent-turn".to_owned());
                let _ = run.emit(waiting).await;
                Ok(())
            })
        }));
        ask
    }

    /// `askPermission` for one option of this kind.
    pub async fn permission(&self, option: &str, kind: &str) -> Result<Option<String>> {
        if kind != "allow_once" && kind != "reject_once" {
            return Ok(None);
        }
        let mut ask = self.ask(HumanInputKind::Permission, "Execute once?");
        ask.options = vec![GateOption::new(option.to_owned(), "Allow".to_owned())];
        ask.permission_options = Some(vec![PermissionChoice {
            option_id: option.to_owned(),
            kind: kind.to_owned(),
        }]);
        let call = json!({ "toolCallId": "same-tool", "title": "Execute once?", "kind": "execute" });
        ask.context = JsonObject::from_iter([("toolCall".to_owned(), call)]);
        ask_human_input(ask).await
    }

    /// `askElicitation`.
    pub async fn question(&self, form: &ElicitationForm, tool_call_id: &str) -> Result<Option<ElicitationAnswer>> {
        let mut ask = self.ask(HumanInputKind::Question, &form.message);
        ask.elicitation = Some(form.clone());
        ask.context = JsonObject::from_iter([
            ("elicitation".to_owned(), orrery_js::json::to_value(form)),
            ("toolCallId".to_owned(), json!(tool_call_id)),
        ]);
        let answer = ask_human_input(ask).await?;
        answer.map(|answer| parse_elicitation_answer(form, &answer)).transpose()
    }

    /// Hold a session with live controls while `turn` runs.
    pub async fn with_session(&self, session: Rc<dyn AgentSession>, turn: impl Future<Output = ()>) {
        let run = self.run().clone();
        let emit: EmitOwn = Rc::new(move |event| {
            let run = run.clone();
            Box::pin(async move { run.emit(event).await })
        });
        let hold = self.held.sessions.hold(LiveSessionEntry {
            run_id: self.run().id.clone(),
            step_run_id: self.ctx.step_id().to_owned(),
            session,
            emit,
            live: None,
        });
        turn.await;
        hold.end().await;
    }
}

type Play = Box<dyn Fn(Rc<Turn>) -> LocalBoxFuture<'static, Result<()>>>;

/// The executor of every agent step.
pub struct Agent {
    play: Play,
    /// The sessions that were opened, in order.
    pub sessions: RefCell<Vec<String>>,
}

impl Agent {
    pub fn new<T: Future<Output = Result<()>> + 'static>(play: impl Fn(Rc<Turn>) -> T + 'static) -> Rc<Self> {
        Rc::new(Agent {
            play: Box::new(move |turn| Box::pin(play(turn))),
            sessions: RefCell::default(),
        })
    }
}

#[async_trait(?Send)]
impl NodeExecutor for Agent {
    fn node_type(&self) -> &str {
        "agent"
    }
    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        let session_id = format!("session-{}", self.sessions.borrow().len() + 1);
        self.sessions.borrow_mut().push(session_id.clone());
        let turn = Rc::new(Turn {
            held: ctx.services().get().expect("what a session needs"),
            ctx,
            session_id,
            ended: AbortController::new(),
        });
        let played = (self.play)(turn.clone()).await;
        turn.ended.abort("the session is closed");
        played?;
        Ok(StepOutcome::completed_data(JsonObject::new()))
    }
}
