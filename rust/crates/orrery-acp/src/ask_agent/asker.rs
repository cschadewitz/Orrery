//! Asking an installed agent one question on its own sign-in: a model call through Claude Code, Codex or an
//! ACP agent instead of an HTTPS endpoint and a key.
//!
//! - **One question, one session.** Each has its own process and its own empty directory, removed once that
//!   process has been stopped. That is all this keeps apart: an agent with tools, or one that keeps history,
//!   can still leave something elsewhere on the machine. Because an agent takes seconds to start, the next
//!   session is started as soon as a question has been sent, so a question normally meets one that is already
//!   running ([`AgentAnswer::warm`]).
//! - **An answer is only words.** A turn that called a tool, or asked to, ends as `used-a-tool` and its answer
//!   is dropped. `own_tools_none` says whether that is the only defence: true when the route takes the agent's
//!   tools away before the turn (Claude Agent SDK), false when the agent still has them and may have used one
//!   before Orrery heard of it (Codex, ACP).
//! - **The caller's part.** The answer is the model's text as it came: the caller checks it against the schema.
//!   The caller also decides whether the route's experimental setting is on, whether the text may be sent to
//!   this agent, and how often: nothing here reads a flag, a grant or a budget.
//!
//! From packages/agents/src/ask-agent/asker.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::{
    AbortController, AbortSignal, ErrorCode, InFlight, JsonObject, Logger, OrreryError, Promise, Result, Subscription,
    describe_error, json, node_path, silent_logger,
};
use orrery_claude::adapter::ClaudeAdapterProgram;
use orrery_contracts::acp::{SessionUpdate, StopReason};
use orrery_contracts::agents::{AgentSession, ConfigOptionValue, TurnResult};
use orrery_js::string;
use orrery_model::agent::config_option_values;
use orrery_model::evals::Cost;
use orrery_model::{AgentSpec, SessionConfigOption, SessionConfigOptionSelect};
use orrery_sys::fs::{self, RmOptions};
use orrery_sys::os;

use super::agent::{AgentAskAccount, AgentAskRoute, AskedSession, ask_route, askable_agent};
use super::errors::{AgentAskFailed, AgentAskFailure, AskStep, ask_failure};
use super::routes::{AgentAskUsage, AskRouteOptions, AskRouteSeams, AskSession, open_ask_session};

/// What an asker is opened with. Make one with [`AgentAskerOptions::new`] and set what the caller needs.
#[derive(Clone)]
pub struct AgentAskerOptions {
    /// The configured agent; its `driver` chooses the route, ACP when it names none.
    pub agent: AgentSpec,
    /// The Node process that holds the Claude Agent SDK. Without it an agent on that route is `unsupported`.
    pub claude_adapter: Option<ClaudeAdapterProgram>,
    /// A model the agent offers, by the id it offers it under. Default: the agent's own choice.
    pub model: Option<String>,
    pub effort: Option<String>,
    /// What the model is told before every question.
    pub system: String,
    /// The JSON Schema the answer is asked to match.
    pub schema: JsonObject,
    /// `account: "plan"`: ask only a session that says it is on the person's plan, and never one on an API key
    /// or one that cannot tell, as over ACP (`not-on-a-plan`). A person can sign in differently between two
    /// questions, so every session is held to it, and the one a question goes to is looked at again just
    /// before. Otherwise any sign-in will do.
    pub on_a_plan: bool,
    /// `false`: no session is started ahead of the next question, for a caller that has only one.
    pub starts_next: bool,
    /// Cancels the first start. After that, `close` ends the asker.
    pub signal: AbortSignal,
    pub logger: Rc<dyn Logger>,
}

impl AgentAskerOptions {
    pub fn new(agent: AgentSpec, system: impl Into<String>, schema: JsonObject) -> Self {
        AgentAskerOptions {
            agent,
            claude_adapter: None,
            model: None,
            effort: None,
            system: system.into(),
            schema,
            on_a_plan: false,
            starts_next: true,
            signal: AbortSignal::never(),
            logger: silent_logger(),
        }
    }
}

/// What answers, as the most recently started session reported it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentAskerIdentity {
    /// The agent program's version.
    pub version: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub account: AgentAskAccount,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AgentAnswer {
    /// The model's text, unchecked.
    pub text: String,
    /// Of the session that answered; [`AgentAsker::own_tools_none`] is that of the one started last.
    pub own_tools_none: bool,
    /// The session was already running when the question came.
    pub warm: bool,
    pub model: Option<String>,
    pub usage: Option<AgentAskUsage>,
    /// What the agent said the question cost: its own estimate, and absent when it said nothing.
    pub cost: Option<Cost>,
}

/// Gets the running session the question is about to be handed to, in the same turn. A failure stops the
/// question there: nothing is sent.
pub type BeforeSend = Box<dyn FnOnce(&AskedSession) -> Result<()>>;

#[derive(Default)]
pub struct AskOptions {
    pub signal: Option<AbortSignal>,
    pub before_send: Option<BeforeSend>,
}

/// An agent that can be asked questions. Clones are the same one.
#[derive(Clone)]
pub struct AgentAsker(Rc<Asker>);

impl AgentAsker {
    pub fn route(&self) -> AgentAskRoute {
        ask_route(&self.0.options.agent)
    }

    pub fn own_tools_none(&self) -> bool {
        self.0.own_tools_none.get()
    }

    pub fn identity(&self) -> AgentAskerIdentity {
        self.0.identity.borrow().clone()
    }

    /// Resolves once the next question would meet a running session; fails as `ask` would.
    pub async fn ready(&self) -> Result<(), AgentAskFailed> {
        self.0.ready().await
    }

    /// One question at a time. It goes on to its end, or until its signal is aborted, whether or not anybody
    /// waits for the answer.
    pub fn ask(&self, text: &str, options: AskOptions) -> Promise<Result<AgentAnswer, AgentAskFailed>> {
        let (asker, text) = (self.0.clone(), text.to_owned());
        let asked = Promise::start(async move { asker.ask(&text, options).await });
        // `close` waits for it, and so for the stop of its session.
        let answered = asked.clone();
        self.0.track(async move {
            let _the_caller_has_it = answered.await;
            Ok(())
        });
        asked
    }

    /// Ends a question still running, stops every process and removes their directories, whether or not
    /// anybody waits for that.
    pub fn close(&self) -> Promise<()> {
        self.0.close()
    }
}

pub async fn open_agent_asker(options: AgentAskerOptions) -> Result<AgentAsker, AgentAskFailed> {
    open_agent_asker_with(options, AskRouteSeams::default()).await
}

/// [`open_agent_asker`] with its test seams.
pub async fn open_agent_asker_with(
    options: AgentAskerOptions,
    seams: AskRouteSeams,
) -> Result<AgentAsker, AgentAskFailed> {
    // The open goes on to its end, and cleans up after a failure, whether or not anybody waits for it. A
    // caller gives up by aborting `signal`.
    Promise::start(open(options, seams)).await
}

async fn open(mut options: AgentAskerOptions, seams: AskRouteSeams) -> Result<AgentAsker, AgentAskFailed> {
    let signal = options.signal.clone();
    if signal.aborted() {
        return Err(AgentAskFailed::new(AgentAskFailure::Cancelled, &options.agent.id));
    }
    options.agent =
        askable_agent(&options.agent).map_err(|error| ask_failure(&options.agent.id, error, AskStep::Start))?;
    let asker = Rc::new(Asker {
        options,
        seams,
        life: AbortController::new(),
        pending: RefCell::default(),
        identity: RefCell::default(),
        own_tools_none: Cell::new(false),
        next: RefCell::default(),
        busy: Cell::new(false),
        closing: RefCell::default(),
    });

    let starting = asker.clone();
    let cancel_start = signal.on_abort(move |_| drop(starting.close()));
    let started = asker.ready().await;
    drop(cancel_start);
    if let Err(failed) = started {
        // Its processes are stopped on their own time; the caller has its answer.
        drop(asker.close());
        return Err(failed);
    }
    Ok(AgentAsker(asker))
}

/// One started session, waiting for its question.
struct Slot {
    /// Settled once it is running.
    opened: Promise<Result<Rc<Started>, AgentAskFailed>>,
}

struct Started {
    asked: AskSession,
    /// Settles once the agent does anything but answer.
    tool_use: Promise<()>,
    _tool_calls: Subscription,
    cwd: String,
}

impl Started {
    /// Stops the process, then removes its directory.
    async fn stop(&self) -> Result<()> {
        let closed = self.asked.session.close().await;
        remove_directory(&self.cwd).await?;
        closed
    }
}

async fn remove_directory(cwd: &str) -> Result<()> {
    let options = RmOptions {
        max_retries: 5,
        retry_delay_ms: 100,
        ..RmOptions::all()
    };
    Ok(fs::rm(cwd, options).await?)
}

/// What a session said while it had its question.
#[derive(Default)]
struct Heard {
    text: RefCell<String>,
    cost: RefCell<Option<Cost>>,
}

impl Heard {
    fn update(&self, update: &SessionUpdate) {
        // A running total for the session, and this question is all the session does.
        if let SessionUpdate::UsageUpdate(usage) = update
            && let Some(cost) = &usage.cost
            && cost.amount.is_finite()
            && cost.amount >= 0.0
        {
            *self.cost.borrow_mut() = Some(Cost {
                currency: cost.currency.clone(),
                amount: cost.amount,
            });
        }
        if let Some(text) = update.agent_text() {
            self.text.borrow_mut().push_str(text);
        }
    }
}

struct Asker {
    options: AgentAskerOptions,
    seams: AskRouteSeams,
    /// Aborted by `close`.
    life: AbortController,
    /// Starts, stops and questions still under way, which `close` waits for.
    pending: RefCell<Vec<Promise<()>>>,
    identity: RefCell<AgentAskerIdentity>,
    own_tools_none: Cell<bool>,
    next: RefCell<Option<Rc<Slot>>>,
    busy: Cell<bool>,
    closing: RefCell<Option<Promise<()>>>,
}

impl Asker {
    fn fail(&self, code: AgentAskFailure) -> AgentAskFailed {
        AgentAskFailed::new(code, &self.options.agent.id)
    }

    fn failure(&self, error: OrreryError, step: AskStep) -> AgentAskFailed {
        ask_failure(&self.options.agent.id, error, step)
    }

    /// Fails unless the session is signed in as the caller requires.
    fn check_account(&self, asked: &AskSession) -> Result<(), AgentAskFailed> {
        if self.options.on_a_plan && asked.report.account.get() != AgentAskAccount::Plan {
            return Err(self.fail(AgentAskFailure::NotOnAPlan));
        }
        Ok(())
    }

    fn check_open(&self) -> Result<(), AgentAskFailed> {
        if self.life.signal().aborted() {
            return Err(self.fail(AgentAskFailure::Cancelled));
        }
        Ok(())
    }

    fn debug(&self, message: &str, error: &OrreryError) {
        let fields = json!({ "agentId": self.options.agent.id, "error": describe_error(error) });
        self.options.logger.debug(message, fields);
    }

    /// Runs `work` to its end, which `close` waits for.
    fn track(self: &Rc<Self>, work: impl Future<Output = Result<()>> + 'static) {
        // Nor does Orrery exit before: a session that is given up still has a process to stop and a directory
        // to remove.
        let (asker, in_flight) = (self.clone(), InFlight::new());
        let done = Promise::start(async move {
            let _in_flight = in_flight;
            if let Err(error) = work.await {
                asker.debug("asking an agent: a session did not end cleanly", &error);
            }
        });
        let mut pending = self.pending.borrow_mut();
        pending.retain(|work| !work.is_settled());
        pending.push(done);
    }

    fn stop(self: &Rc<Self>, started: Rc<Started>) {
        self.track(async move { started.stop().await });
    }

    /// Starts a session in a directory of its own. It is empty and this session's alone: nothing of the
    /// person's, or of an earlier question, is in it.
    async fn start(&self) -> Result<Started> {
        let prefix = node_path::join(&[&os::tmpdir(), "orrery-ask-"]);
        let cwd = fs::realpath(fs::mkdtemp(prefix).await?).await?;
        let started = self.start_in(&cwd).await;
        if started.is_err()
            && let Err(left) = remove_directory(&cwd).await
        {
            self.debug("asking an agent: a directory was left", &left);
        }
        started
    }

    async fn start_in(&self, cwd: &str) -> Result<Started> {
        self.check_open()?;
        let (tool_use, used) = Promise::with_resolver();
        let on_tool_use: Rc<dyn Fn()> = Rc::new(move || used.resolve(()));
        let asked = AskRouteOptions {
            agent: self.options.agent.clone(),
            claude_adapter: self.options.claude_adapter.clone(),
            system: self.options.system.clone(),
            schema: self.options.schema.clone(),
            cwd: cwd.to_owned(),
            signal: self.life.signal(),
            logger: self.options.logger.clone(),
            on_tool_use: on_tool_use.clone(),
        };
        let asked = open_ask_session(asked, &self.seams).await?;
        match self.set_up(&asked, on_tool_use).await {
            Ok(tool_calls) => Ok(Started {
                asked,
                tool_use,
                _tool_calls: tool_calls,
                cwd: cwd.to_owned(),
            }),
            Err(error) => {
                // Before the directory goes: the process may still write in it.
                let _ = asked.session.close().await;
                Err(error)
            }
        }
    }

    /// Holds a new session to what the caller asked for, and has `on_tool_use` hear its tool calls.
    async fn set_up(&self, asked: &AskSession, on_tool_use: Rc<dyn Fn()>) -> Result<Subscription> {
        self.check_account(asked)?;
        let session = &asked.session;
        let tool_calls = session.on_update(Box::new(move |event| {
            if matches!(event.raw, SessionUpdate::ToolCall(_) | SessionUpdate::ToolCallUpdate(_)) {
                on_tool_use();
            }
        }));
        let model = self.choose(session, &MODEL, self.options.model.as_deref()).await?;
        let effort = self.choose(session, &EFFORT, self.options.effort.as_deref()).await?;
        self.check_open()?;
        *self.identity.borrow_mut() = AgentAskerIdentity {
            version: asked.version.clone(),
            model,
            effort,
            account: asked.report.account.get(),
        };
        self.own_tools_none.set(session.own_tools_none());
        Ok(tool_calls)
    }

    /// Puts the session on `wanted`, and returns what it is on. Never settles for another value.
    async fn choose(
        &self,
        session: &Rc<dyn AgentSession>,
        choice: &Choice,
        wanted: Option<&str>,
    ) -> Result<Option<String>> {
        let current = || choice.of(session).map(|option| option.current_value);
        let Some(wanted) = wanted.filter(|wanted| current().as_deref() != Some(wanted)) else {
            return Ok(current());
        };
        if let Some(option) = choice.of(session)
            && offers(&option, wanted)
        {
            let value = ConfigOptionValue::Choice(wanted.to_owned());
            session.set_config_option(&option.id, value).await?;
            if current().as_deref() == Some(wanted) {
                return Ok(Some(wanted.to_owned()));
            }
        }
        let agent = &self.options.agent.id;
        let message = format!("agent {agent} does not offer {} '{wanted}'", choice.name);
        let details = json!({ "agentId": agent, "reason": choice.not_offered });
        Err(OrreryError::new(ErrorCode::NotSupported, message).with_details(details))
    }

    /// The session the next question gets, started now if there is none.
    fn prepare(self: &Rc<Self>) -> Rc<Slot> {
        if let Some(slot) = &*self.next.borrow() {
            return slot.clone();
        }
        let (opened, settle) = Promise::with_resolver();
        let slot = Rc::new(Slot { opened });
        *self.next.borrow_mut() = Some(slot.clone());
        let (asker, own) = (self.clone(), slot.clone());
        self.track(async move {
            match asker.start().await {
                Ok(started) => {
                    let started = Rc::new(started);
                    asker.drop_when_ended(own, started.clone());
                    settle.resolve(Ok(started));
                    Ok(())
                }
                Err(error) => {
                    asker.take(&own);
                    let failed = asker.failure(error, AskStep::Start);
                    settle.resolve(Err(failed.clone()));
                    Err(failed.into())
                }
            }
        });
        slot
    }

    /// Takes `slot` from the next question. False when it was not waiting for one any more.
    fn take(&self, slot: &Rc<Slot>) -> bool {
        self.next.borrow_mut().take_if(|next| Rc::ptr_eq(next, slot)).is_some()
    }

    /// A session that ends while it waits is not handed to a question.
    fn drop_when_ended(self: &Rc<Self>, slot: Rc<Slot>, started: Rc<Started>) {
        let asker = self.clone();
        orrery_base::spawn(async move {
            started.asked.session.closed().await;
            if asker.take(&slot) {
                asker.stop(started);
            }
        });
    }

    async fn ready(self: &Rc<Self>) -> Result<(), AgentAskFailed> {
        self.check_open()?;
        let opened = self.prepare().opened.clone();
        self.unless_cancelled(&self.life.signal(), opened).await??;
        Ok(())
    }

    async fn unless_cancelled<T>(
        &self,
        signal: &AbortSignal,
        work: impl Future<Output = T>,
    ) -> Result<T, AgentAskFailed> {
        let done = signal.race(work).await;
        done.map_err(|_| self.fail(AgentAskFailure::Cancelled))
    }

    async fn ask(self: &Rc<Self>, text: &str, options: AskOptions) -> Result<AgentAnswer, AgentAskFailed> {
        let life = self.life.signal();
        let signal = match &options.signal {
            Some(signal) => AbortSignal::any([&life, signal]),
            None => life,
        };
        if signal.aborted() {
            return Err(self.fail(AgentAskFailure::Cancelled));
        }
        if self.busy.replace(true) {
            return Err(self.fail(AgentAskFailure::Busy));
        }
        let heard = Rc::new(Heard::default());
        let answered = self.ask_next(text, &signal, options.before_send, &heard).await;
        self.busy.set(false);
        let cost = heard.cost.take();
        match answered {
            Ok(answer) => Ok(AgentAnswer { cost, ..answer }),
            Err(error) => {
                let failed = self.failure(error, AskStep::Answer);
                Err(AgentAskFailed { cost, ..failed })
            }
        }
    }

    /// Asks the next session, and stops it.
    async fn ask_next(
        self: &Rc<Self>,
        text: &str,
        signal: &AbortSignal,
        before_send: Option<BeforeSend>,
        heard: &Rc<Heard>,
    ) -> Result<AgentAnswer> {
        let slot = self.prepare();
        let warm = slot.opened.is_settled();
        // A cancelled wait leaves the session to the next question.
        let started = self.unless_cancelled(signal, slot.opened.clone()).await??;
        self.take(&slot);
        let answered = self.ask_started(&started, text, signal, before_send, heard).await;
        self.stop(started);
        Ok(AgentAnswer { warm, ..answered? })
    }

    async fn ask_started(
        self: &Rc<Self>,
        started: &Started,
        text: &str,
        signal: &AbortSignal,
        before_send: Option<BeforeSend>,
        heard: &Rc<Heard>,
    ) -> Result<AgentAnswer> {
        let (asked, session) = (&started.asked, &started.asked.session);
        let hearing = heard.clone();
        let _heard = session.on_update(Box::new(move |event| hearing.update(&event.raw)));
        let (text, options) = asked.question(text);
        let typed = options.output_schema.is_some();

        // From this check until the session has the question, nothing else runs.
        self.check_account(asked)?;
        let own_tools_none = session.own_tools_none();
        if let Some(before_send) = before_send {
            before_send(&AskedSession {
                own_tools_none,
                account: asked.report.account.get(),
            })?;
        }
        let asking = session.clone();
        let turn = Promise::start(async move { asking.prompt(text.into(), options).await });
        if self.options.starts_next {
            self.prepare();
        }

        let ended = async {
            tokio::select! {
                biased;
                () = started.tool_use.clone() => Err(self.fail(AgentAskFailure::UsedATool).into()),
                ended = turn => ended,
            }
        };
        let result = self.unless_cancelled(signal, ended).await??;
        if started.tool_use.is_settled() {
            return Err(self.fail(AgentAskFailure::UsedATool).into());
        }
        let text = answer_text(result, heard.text.take(), typed).map_err(|code| self.fail(code))?;
        let named = asked.report.model.borrow().clone();
        Ok(AgentAnswer {
            text,
            own_tools_none,
            warm: false,
            model: named.or_else(|| Some(MODEL.of(session)?.current_value)),
            usage: asked.report.usage.get(),
            cost: None,
        })
    }

    fn close(self: &Rc<Self>) -> Promise<()> {
        if let Some(closing) = &*self.closing.borrow() {
            return closing.clone();
        }
        let (closing, closed) = Promise::with_resolver();
        *self.closing.borrow_mut() = Some(closing.clone());
        self.life.abort_default();
        if let Some(waiting) = self.next.take() {
            self.track(async move {
                // One that did not start, or not cleanly stop, is nothing a caller of `close` can act on.
                if let Ok(started) = waiting.opened.clone().await {
                    let _ = started.stop().await;
                }
                Ok(())
            });
        }
        let asker = self.clone();
        orrery_base::spawn(async move {
            asker.settle().await;
            closed.resolve(());
        });
        closing
    }

    /// Waits until nothing is under way, what that starts included.
    async fn settle(&self) {
        loop {
            let under_way = self.pending.borrow_mut().pop();
            match under_way {
                Some(work) => work.await,
                None => return,
            }
        }
    }
}

/// The turn's answer, or why it has none.
fn answer_text(result: TurnResult, said: String, typed: bool) -> Result<String, AgentAskFailure> {
    match result.stop_reason {
        StopReason::EndTurn => {}
        StopReason::Refusal => return Err(AgentAskFailure::Refused),
        StopReason::MaxTokens => return Err(AgentAskFailure::Truncated),
        StopReason::MaxTurnRequests | StopReason::Cancelled | StopReason::Other(_) => {
            return Err(AgentAskFailure::AgentFailed);
        }
    }
    // A route that takes the schema names its final answer; the rest is what the model said.
    let text = if typed {
        result.final_answer.unwrap_or_default()
    } else {
        said
    };
    if string::trim(&text).is_empty() {
        return Err(AgentAskFailure::NoAnswer);
    }
    Ok(text)
}

/// One of the options an agent lets its session choose from.
struct Choice {
    category: &'static str,
    name: &'static str,
    /// Why a session is refused when the agent does not offer the value.
    not_offered: &'static str,
}

const MODEL: Choice = Choice {
    category: "model",
    name: "model",
    not_offered: "model-not-offered",
};
const EFFORT: Choice = Choice {
    category: "thought_level",
    name: "reasoning effort",
    not_offered: "effort-not-offered",
};

impl Choice {
    fn of(&self, session: &Rc<dyn AgentSession>) -> Option<SessionConfigOptionSelect> {
        let options = session.config_options().into_iter();
        options
            .filter_map(|option| match option {
                SessionConfigOption::Select(select) => Some(select),
                SessionConfigOption::Boolean(_) => None,
            })
            .find(|select| select.category.as_deref() == Some(self.category))
    }
}

fn offers(option: &SessionConfigOptionSelect, wanted: &str) -> bool {
    let option = SessionConfigOption::Select(option.clone());
    config_option_values(&option).iter().any(|value| value.value == wanted)
}
