//! Agents whose turns a test plays, in sessions that the engine opens.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortController, AbortSignal, LocalBoxFuture, Result, json};
use orrery_contracts::acp::{
    PermissionOption, PermissionOptionKind, RequestPermissionRequest, StopReason, ToolCallUpdate,
};
use orrery_contracts::agents::{
    AboutElicitation, AgentSession, AskElicitation, AskPermission, OpenSessionOptions, PermissionInvocation,
    SessionLayer, TurnResult,
};
use orrery_model::ElicitationForm;
use orrery_model::elicitation::ElicitationAnswer;
use orrery_run::orchestrator::{SessionFactory, SessionOrigin};
use orrery_sys::crypto::random_uuid;
use orrery_testkit::FakeSession;

/// One turn of an agent's session.
pub struct Turn {
    session_id: String,
    ask_permission: Option<AskPermission>,
    ask_elicitation: Option<AskElicitation>,
    /// Ends with the turn and with its session.
    signal: AbortSignal,
}

impl Turn {
    fn invocation(&self) -> PermissionInvocation {
        PermissionInvocation {
            session_id: self.session_id.clone(),
            turn_id: format!("{}-turn", self.session_id),
            invocation_id: format!("invocation-{}", random_uuid()),
            signal: self.signal.clone(),
            on_answer_note: None,
            on_note: None,
        }
    }

    /// `askPermission` for one option of this kind.
    pub async fn permission(&self, option: &str, kind: PermissionOptionKind) -> Result<Option<String>> {
        let call = ToolCallUpdate::new("same-tool")
            .with("title", json!("Execute once?"))
            .with("kind", json!("execute"));
        let options = vec![PermissionOption::new(option, "Allow", kind)];
        let request = RequestPermissionRequest::new(self.session_id.clone(), call, options);
        let ask = self.ask_permission.as_ref().expect("a way to ask for permission");
        ask(request, Some(self.invocation()), None).await
    }

    /// `askElicitation`.
    pub async fn question(&self, form: &ElicitationForm, tool_call_id: &str) -> Result<Option<ElicitationAnswer>> {
        let about = AboutElicitation {
            tool_call_id: Some(tool_call_id.to_owned()),
            judged: None,
        };
        let ask = self.ask_elicitation.as_ref().expect("a way to ask a question");
        ask(form.clone(), self.invocation(), about).await
    }
}

type Play = Rc<dyn Fn(Rc<Turn>) -> LocalBoxFuture<'static, Result<()>>>;

/// The program behind every agent.
pub struct Agent {
    play: Play,
    /// The sessions that were opened, in order.
    pub sessions: RefCell<Vec<String>>,
}

impl Agent {
    pub fn new<T: Future<Output = Result<()>> + 'static>(play: impl Fn(Rc<Turn>) -> T + 'static) -> Rc<Self> {
        Rc::new(Agent {
            play: Rc::new(move |turn| Box::pin(play(turn))),
            sessions: RefCell::default(),
        })
    }
}

#[async_trait(?Send)]
impl SessionFactory for Agent {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        let id = format!("session-{}", self.sessions.borrow().len() + 1);
        self.sessions.borrow_mut().push(id.clone());
        let mut session = FakeSession::new(&id, &options.agent.id);
        session.cwd = options.cwd;
        let lifetime = AbortController::new();
        let (play, alive) = (self.play.clone(), lifetime.signal());
        let (ask_permission, ask_elicitation) = (options.ask_permission, options.ask_elicitation);
        session.on_prompt = Some(Box::new(move |_, turn| {
            let played = play(Rc::new(Turn {
                session_id: id.clone(),
                ask_permission: ask_permission.clone(),
                ask_elicitation: ask_elicitation.clone(),
                signal: AbortSignal::any([&alive].into_iter().chain(&turn.signal)),
            }));
            Box::pin(async move {
                played.await?;
                Ok(TurnResult::new(StopReason::EndTurn, 1))
            })
        }));
        let session = Rc::new(session);
        Ok(Rc::new(Session { session, lifetime }))
    }
}

/// A question ends with the session that asked it.
struct Session {
    session: Rc<dyn AgentSession>,
    lifetime: AbortController,
}

#[async_trait(?Send)]
impl SessionLayer for Session {
    fn inner(&self) -> &Rc<dyn AgentSession> {
        &self.session
    }

    async fn cancel(&self) -> Result<()> {
        self.lifetime.abort_default();
        Ok(())
    }

    async fn close(&self) -> Result<()> {
        self.lifetime.abort_default();
        self.session.close().await
    }
}
