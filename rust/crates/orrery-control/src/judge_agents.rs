//! The running agents the plain-language rule judge asks (#701, `orrery_judge::plain_rule_agent`).
//!
//! An agent takes seconds to start, so every session's judge shares them: one that can take a question
//! is reused, a second is started when a call arrives while the first is answering, and past that the
//! call is refused and goes to the person. Each question still gets a session of its own
//! ([`AgentAsker`]). An agent nobody asked for a while is stopped, and so is the one longest idle when
//! another setup needs its place.
//!
//! From packages/daemon/src/judge-agents.ts, with the types of packages/agents/src/ask-agent/asker.ts
//! that it needs. Those belong in `orrery_acp::ask_agent`: `open_agent_asker` takes them there when it
//! is ported, and this module then uses them from there.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::future::join_all;
use orrery_acp::ask_agent::{AgentAskFailed, AgentAskFailure};
use orrery_base::{
    AbortController, AbortSignal, LocalBoxFuture, Logger, OrreryError, Promise, Result, json, silent_logger, spawn,
};
use orrery_js::json::stringify;
use orrery_judge::plain_rule_agent::{BeforeAsk, PlainRuleAgentService, PlainRuleAgentSetup};
use orrery_model::AgentSpec;
use serde_json::Value;
use tokio::task::AbortHandle;
use tokio::time::sleep;

/// How an agent is started to be asked.
pub struct AgentAskerOptions {
    /// The configured agent; its `driver` chooses the route, ACP when it names none.
    pub agent: AgentSpec,
    /// A model the agent offers, by the id it offers it under. Default: the agent's own choice.
    pub model: Option<String>,
    pub effort: Option<String>,
    /// What the model is told before every question.
    pub system: String,
    /// The JSON Schema the answer is asked to match.
    pub schema: Value,
    /// `account: "plan"`: ask only a session that says it is on the person's plan, and never one on an
    /// API key or one that cannot tell, as over ACP (`NotOnAPlan`). A person can sign in differently
    /// between two questions, so every session is held to it, and the one a question goes to is looked
    /// at again just before. Otherwise any sign-in will do.
    pub on_a_plan: bool,
    /// Cancels the first start. After that, `close` ends the asker.
    pub signal: AbortSignal,
    pub logger: Rc<dyn Logger>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgentAskUsage {
    /// Every input token the model read, cached ones included.
    pub input_tokens: i64,
    pub output_tokens: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentAnswer {
    /// The model's text, unchecked.
    pub text: String,
    /// Whether the session that answered had no tools of its own, as `AskedSession` says it.
    pub own_tools_none: bool,
    /// The session was already running when the question came.
    pub warm: bool,
    pub model: Option<String>,
    pub usage: Option<AgentAskUsage>,
}

/// One running agent.
#[async_trait(?Send)]
pub trait AgentAsker {
    /// One question at a time. `before_send` gets the running session the question is about to be
    /// handed to, in the same turn; a refusal there stops the question, and nothing is sent.
    async fn ask(
        &self,
        text: &str,
        signal: &AbortSignal,
        before_send: BeforeAsk,
    ) -> std::result::Result<AgentAnswer, AgentAskFailed>;
    /// Ends a question still running, stops every process and removes their directories.
    async fn close(&self);
}

type Opened = std::result::Result<Rc<dyn AgentAsker>, AgentAskFailed>;

/// `openAgentAsker`.
pub type OpenAgentAsker = Rc<dyn Fn(AgentAskerOptions) -> LocalBoxFuture<'static, Opened>>;

pub struct JudgeAgentsOptions {
    pub logger: Rc<dyn Logger>,
    /// How long an agent is kept ready without a question.
    pub idle: Duration,
    /// Agents at once with the same setup, and in all. Each may hold one more process, started for its
    /// next question.
    pub per_setup: usize,
    pub total: usize,
    /// In the TypeScript only tests give one. It is required here until `open_agent_asker` is ported,
    /// and is then the default.
    pub open: OpenAgentAsker,
}

impl JudgeAgentsOptions {
    pub fn new(open: OpenAgentAsker) -> Self {
        Self {
            logger: silent_logger(),
            idle: Duration::from_secs(10 * 60),
            per_setup: 2,
            total: 4,
            open,
        }
    }
}

struct Entry {
    key: String,
    asker: Promise<Opened>,
    stop: AbortController,
    busy: Cell<bool>,
    used_at: Cell<u64>,
    /// The timer that stops it once it has been idle too long.
    idle: RefCell<Option<AbortHandle>>,
}

impl Entry {
    fn set_idle(&self, timer: Option<AbortHandle>) {
        if let Some(old) = self.idle.replace(timer) {
            old.abort();
        }
    }
}

struct Pool {
    options: JudgeAgentsOptions,
    /// In the order they were started.
    entries: RefCell<Vec<Rc<Entry>>>,
    stopping: RefCell<Vec<Promise<()>>>,
    closed: Cell<bool>,
    clock: Cell<u64>,
}

impl Pool {
    fn holds(&self, entry: &Rc<Entry>) -> bool {
        self.entries.borrow().iter().any(|held| Rc::ptr_eq(held, entry))
    }

    fn drop_entry(&self, entry: &Rc<Entry>) {
        if !self.holds(entry) {
            return;
        }
        self.entries.borrow_mut().retain(|held| !Rc::ptr_eq(held, entry));
        entry.set_idle(None);
        entry.stop.abort_default();
        let asker = entry.asker.clone();
        let done = Promise::spawn(async move {
            if let Ok(asker) = asker.await {
                asker.close().await;
            }
        });
        let mut stopping = self.stopping.borrow_mut();
        stopping.retain(|stop| !stop.is_settled());
        stopping.push(done);
    }

    fn rest(self: &Rc<Self>, entry: &Rc<Entry>) {
        entry.busy.set(false);
        self.clock.set(self.clock.get() + 1);
        entry.used_at.set(self.clock.get());
        let (pool, resting) = (Rc::clone(self), Rc::clone(entry));
        let idle = sleep(self.options.idle);
        let timer = spawn(async move {
            idle.await;
            pool.drop_entry(&resting);
        });
        entry.set_idle(Some(timer.abort_handle()));
    }

    fn start(self: &Rc<Self>, key: String, setup: &PlainRuleAgentSetup) -> Rc<Entry> {
        let stop = AbortController::new();
        let opening = Promise::start((self.options.open)(AgentAskerOptions {
            agent: setup.spec.clone(),
            model: setup.model.clone(),
            effort: setup.effort.clone(),
            system: setup.system.clone(),
            schema: setup.schema.clone(),
            on_a_plan: setup.on_a_plan,
            signal: stop.signal(),
            logger: Rc::clone(&self.options.logger),
        }));
        let (asker, opened) = Promise::with_resolver();
        let entry = Rc::new(Entry {
            key,
            asker,
            stop,
            busy: Cell::new(false),
            used_at: Cell::new(0),
            idle: RefCell::default(),
        });
        self.entries.borrow_mut().push(Rc::clone(&entry));
        self.rest(&entry);
        let (pool, starting) = (Rc::clone(self), Rc::clone(&entry));
        let agent_id = setup.spec.id.clone();
        spawn(async move {
            let result = opening.await;
            // Before a question hears of the failure, so that the next one starts another agent.
            if let Err(error) = &result {
                pool.drop_entry(&starting);
                // As in the TypeScript, `drop_entry` has aborted `stop` by now, so this is never logged.
                if !starting.stop.signal().aborted() {
                    pool.options.logger.warn(
                        "the plain-language rule judge's agent did not start",
                        json!({ "agentId": agent_id, "code": error.code.as_str() }),
                    );
                }
            }
            opened.resolve(result);
        });
        entry
    }

    /// An agent free to answer, or none: starting one when there is room, or room can be made.
    fn free(self: &Rc<Self>, key: String, setup: &PlainRuleAgentSetup) -> Option<Rc<Entry>> {
        let entries = self.entries.borrow().clone();
        let same = || entries.iter().filter(|entry| entry.key == key);
        if let Some(ready) = same().find(|entry| !entry.busy.get()) {
            return Some(Rc::clone(ready));
        }
        if same().count() >= self.options.per_setup {
            return None;
        }
        if entries.len() >= self.options.total {
            let idle = entries.iter().filter(|entry| !entry.busy.get());
            self.drop_entry(idle.min_by_key(|entry| entry.used_at.get())?);
        }
        Some(self.start(key, setup))
    }

    async fn ask(
        self: Rc<Self>,
        setup: &PlainRuleAgentSetup,
        text: &str,
        signal: &AbortSignal,
        before_send: BeforeAsk,
    ) -> std::result::Result<String, AgentAskFailed> {
        let refuse = |code| AgentAskFailed::new(code, &setup.spec.id);
        if self.closed.get() || signal.aborted() {
            return Err(refuse(AgentAskFailure::Cancelled));
        }
        let entry = self
            .free(key_of(setup), setup)
            .ok_or_else(|| refuse(AgentAskFailure::Busy))?;
        entry.busy.set(true);
        entry.set_idle(None);
        // A caller that stops waiting leaves the starting agent to the next question.
        let asker = tokio::select! {
            biased;
            asker = entry.asker.clone() => asker,
            _ = signal.wait() => Err(refuse(AgentAskFailure::Cancelled)),
        };
        let answer = match asker {
            Ok(asker) => asker.ask(text, signal, before_send).await,
            Err(failed) => Err(failed),
        };
        if self.holds(&entry) {
            self.rest(&entry);
        }
        Ok(answer?.text)
    }
}

/// Compared as text: the same agent, started and instructed the same way.
fn key_of(setup: &PlainRuleAgentSetup) -> String {
    let account = setup.on_a_plan.then_some("plan");
    stringify(&(
        &setup.spec,
        &setup.model,
        &setup.effort,
        &setup.system,
        &setup.schema,
        account,
    ))
}

/// The daemon's running judge agents. Every clone is the same ones.
#[derive(Clone)]
pub struct JudgeAgents(Rc<Pool>);

impl JudgeAgents {
    pub fn new(options: JudgeAgentsOptions) -> Self {
        Self(Rc::new(Pool {
            options,
            entries: RefCell::default(),
            stopping: RefCell::default(),
            closed: Cell::new(false),
            clock: Cell::new(0),
        }))
    }

    /// Stops every agent and refuses later questions.
    pub async fn close(&self) {
        self.0.closed.set(true);
        let entries = self.0.entries.borrow().clone();
        for entry in &entries {
            self.0.drop_entry(entry);
        }
        let stopping = self.0.stopping.borrow().clone();
        join_all(stopping).await;
    }
}

#[async_trait(?Send)]
impl PlainRuleAgentService for JudgeAgents {
    fn warm(&self, setup: &Rc<PlainRuleAgentSetup>) {
        let key = key_of(setup);
        // Never at another setup's cost: a question may do that, a guess may not.
        let taken = {
            let entries = self.0.entries.borrow();
            entries.len() >= self.0.options.total || entries.iter().any(|entry| entry.key == key)
        };
        if !self.0.closed.get() && !taken {
            self.0.start(key, setup);
        }
    }

    async fn ask(
        &self,
        setup: &Rc<PlainRuleAgentSetup>,
        text: &str,
        signal: &AbortSignal,
        before_send: BeforeAsk,
    ) -> Result<String> {
        let pool = Rc::clone(&self.0);
        let (setup, text, signal) = (Rc::clone(setup), text.to_owned(), signal.clone());
        // To its end, whoever stops waiting: the question itself gives the agent back.
        let asked = Promise::start(async move { pool.ask(&setup, &text, &signal, before_send).await });
        asked.await.map_err(OrreryError::from)
    }
}
