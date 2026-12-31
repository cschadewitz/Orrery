//! The scripted coordinator agent (#1881): an in-process agent session with no tools of its own, for
//! the coordinator's host session. Each prompt plays the next turn of a script: say text, call one of
//! the tools Orrery serves it (`local_mcp_servers`, the coordinator's in-process transport), or hang
//! until cancelled.
//!
//! It reports no tools of its own because it has none: it can only say text and call what it was given.
//!
//! From packages/testing/src/scripted-coordinator.ts.

use std::cell::{Cell, RefCell};
use std::collections::{HashSet, VecDeque};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{AbortController, Json, Listeners, Promise, Resolver, Result, Subscription, json};
use orrery_contracts::acp::{SessionUpdate, StopReason, ToolCallUpdate};
use orrery_contracts::agents::{
    AgentSession, ConfigOptionValue, LocalMcpCallContext, LocalMcpContent, LocalMcpServer, LocalMcpToolResult,
    OpenSessionOptions, PromptInput, PromptOptions, SessionConfigOption, SessionContinuity, SessionContinuityMode,
    SessionContinuityReason, SessionUpdateEvent, TurnResult, UpdateListener, summarize_update,
};
use orrery_run::orchestrator::{SessionFactory, SessionOrigin};

/// One step of a scripted turn.
#[derive(Clone)]
pub enum Step {
    Say(String),
    Call(String, Json),
    /// Call a tool and go on without waiting for its answer.
    CallAside(String, Json),
    /// Say what this makes of the prompt and every earlier prompt of the same session: a stand-in for
    /// a model answering from what it was told, and nothing else.
    Answer(Rc<dyn Fn(&str) -> String>),
    /// Play the steps this makes of everything the session has seen so far: its prompts and the text of
    /// every tool result it was answered, in order.
    Follow(Follow),
    /// Wait until the turn is cancelled or the session closes.
    Hang,
}

pub type Follow = Rc<dyn Fn(&[String]) -> Vec<Step>>;

pub fn say(text: &str) -> Step {
    Step::Say(text.to_owned())
}

pub fn call(tool: &str, args: Json) -> Step {
    Step::Call(tool.to_owned(), args)
}

/// What one scripted session saw, for a test to read.
pub struct Record {
    /// Each prompt's text, in order.
    pub prompts: RefCell<Vec<String>>,
    /// Each tool call it made and what it was answered.
    pub calls: RefCell<Vec<(String, LocalMcpToolResult)>>,
    pub closed: Cell<bool>,
    pub cwd: String,
    /// The tools it was served.
    pub tools: Vec<String>,
    pub resumed: Option<String>,
    pub servers: Vec<Rc<dyn LocalMcpServer>>,
}

impl Record {
    /// The text of each call's answer.
    pub fn answers(&self) -> Vec<String> {
        self.calls.borrow().iter().map(|(_, result)| text_of(result)).collect()
    }
}

pub fn text_of(result: &LocalMcpToolResult) -> String {
    let parts = result.content.iter().map(|part| match part {
        LocalMcpContent::Text { text } => text.as_str(),
    });
    parts.collect()
}

/// Opens scripted sessions.
#[derive(Default)]
pub struct ScriptedCoordinator {
    /// The turns to play, in order; the last one repeats.
    pub turns: RefCell<Vec<Vec<Step>>>,
    /// The session does not say that it has no tools of its own.
    pub keeps_own_tools: bool,
    /// Report a session as loaded when `resume_session_id` names one this factory opened.
    pub loads: bool,
    /// The model each session says it runs, in its `model` option; `None`: it names none.
    pub model: Option<&'static str>,
    /// How long the agent of a closed session takes to be gone.
    pub takes_to_end: Cell<Duration>,
    pub records: RefCell<Vec<Rc<Record>>>,
    known: RefCell<HashSet<String>>,
}

impl ScriptedCoordinator {
    pub fn playing(turns: Vec<Vec<Step>>) -> Rc<Self> {
        Rc::new(ScriptedCoordinator {
            turns: turns.into(),
            ..Default::default()
        })
    }

    pub fn record(&self, n: usize) -> Rc<Record> {
        self.records.borrow()[n].clone()
    }

    pub fn opened(&self) -> usize {
        self.records.borrow().len()
    }
}

/// The factory as the coordinator's host takes it.
pub struct Factory(pub Rc<ScriptedCoordinator>);

#[async_trait(?Send)]
impl SessionFactory for Factory {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        let script = self.0.clone();
        let id = format!("scripted-coordinator-{}", script.opened() + 1);
        let resumed = options.resume_session_id.clone();
        let loaded = resumed
            .clone()
            .filter(|resumed| script.loads && script.known.borrow().contains(resumed));
        if let Some(told) = &options.on_session_continuity {
            let (mode, reason) = match (&loaded, &resumed) {
                (Some(_), _) => (SessionContinuityMode::Loaded, SessionContinuityReason::LoadSupported),
                (None, Some(_)) => (SessionContinuityMode::Fresh, SessionContinuityReason::LoadUnsupported),
                (None, None) => (SessionContinuityMode::Fresh, SessionContinuityReason::New),
            };
            told(SessionContinuity { mode, reason });
        }
        let acp_session_id = loaded.unwrap_or_else(|| id.clone());
        script.known.borrow_mut().insert(acp_session_id.clone());
        let servers = options.local_mcp_servers.clone().unwrap_or_default();
        let record = Rc::new(Record {
            prompts: RefCell::default(),
            calls: RefCell::default(),
            closed: Cell::new(false),
            cwd: options.cwd.clone(),
            tools: servers
                .iter()
                .flat_map(|server| server.tools().iter().map(|tool| tool.name.clone()))
                .collect(),
            resumed,
            servers,
        });
        script.records.borrow_mut().push(record.clone());
        Ok(Rc::new(Scripted {
            id,
            agent_id: options.agent.id.clone(),
            host_id: options.host.id().to_owned(),
            acp_session_id,
            script,
            record,
            updates: Listeners::new(),
            closed: Promise::with_resolver().1,
            turn: Cell::new(0),
            cancel: RefCell::default(),
        }))
    }
}

struct Scripted {
    id: String,
    agent_id: String,
    host_id: String,
    acp_session_id: String,
    script: Rc<ScriptedCoordinator>,
    record: Rc<Record>,
    updates: Listeners<SessionUpdateEvent>,
    closed: Resolver<()>,
    turn: Cell<usize>,
    cancel: RefCell<Option<Rc<AbortController>>>,
}

impl Scripted {
    fn emit(&self, update: SessionUpdate) {
        self.updates.emit(&SessionUpdateEvent {
            session_id: self.acp_session_id.clone(),
            summary: summarize_update(&update),
            raw: update,
            at: 0,
        });
    }

    fn tool_update(&self, id: &str, fields: Json) -> ToolCallUpdate {
        let mut update = ToolCallUpdate::new(id.to_owned());
        for (name, value) in fields.as_object().into_iter().flatten() {
            update = update.with(name, value.clone());
        }
        update
    }

    async fn play(&self, stop: &AbortController, steps: Vec<Step>) -> Result<()> {
        let mut queue = VecDeque::from(steps);
        let mut n = 0;
        while let Some(step) = queue.pop_front() {
            if stop.signal().aborted() {
                break;
            }
            match step {
                Step::Follow(follow) => {
                    let mut seen = self.record.prompts.borrow().clone();
                    seen.extend(self.record.answers());
                    let next = follow(&seen);
                    for step in next.into_iter().rev().filter(|step| !matches!(step, Step::Follow(_))) {
                        queue.push_front(step);
                    }
                }
                Step::Say(text) => self.emit(SessionUpdate::agent_message(text)),
                Step::Answer(answer) => {
                    let context = self.record.prompts.borrow().join("\n");
                    let said = answer(&context);
                    if !said.is_empty() {
                        self.emit(SessionUpdate::agent_message(said));
                    }
                }
                Step::Call(tool, args) => {
                    let id = format!("{}-call-{n}", self.id);
                    let started = json!({ "title": tool, "kind": "other", "status": "in_progress" });
                    self.emit(SessionUpdate::ToolCall(self.tool_update(&id, started)));
                    let result = self.call(&tool, args, stop).await?;
                    let failed = result.is_error == Some(true);
                    self.record.calls.borrow_mut().push((tool, result));
                    let ended = json!({ "status": if failed { "failed" } else { "completed" } });
                    self.emit(SessionUpdate::ToolCallUpdate(self.tool_update(&id, ended)));
                }
                Step::CallAside(tool, args) => {
                    let offers =
                        |server: &&Rc<dyn LocalMcpServer>| server.tools().iter().any(|offered| offered.name == tool);
                    let server = self.record.servers.iter().find(offers).expect("the tool").clone();
                    let signal = stop.signal();
                    orrery_base::spawn(async move {
                        let _ = server.call(&tool, args, signal, LocalMcpCallContext::default()).await;
                    });
                    // The call begins before the next step.
                    tokio::task::yield_now().await;
                }
                Step::Hang => {
                    stop.signal().wait().await;
                }
            }
            n += 1;
        }
        Ok(())
    }

    async fn call(&self, tool: &str, args: Json, stop: &AbortController) -> Result<LocalMcpToolResult> {
        let serves = |server: &&Rc<dyn LocalMcpServer>| server.tools().iter().any(|offered| offered.name == tool);
        match self.record.servers.iter().find(serves) {
            Some(server) => {
                let context = LocalMcpCallContext::default();
                server.call(tool, args, stop.signal(), context).await
            }
            None => Ok(LocalMcpToolResult {
                is_error: Some(true),
                ..LocalMcpToolResult::text(format!("no tool {tool}"))
            }),
        }
    }
}

#[async_trait(?Send)]
impl AgentSession for Scripted {
    fn id(&self) -> &str {
        &self.id
    }
    fn agent_id(&self) -> &str {
        &self.agent_id
    }
    fn host_id(&self) -> &str {
        &self.host_id
    }
    fn cwd(&self) -> &str {
        &self.record.cwd
    }
    fn acp_session_id(&self) -> &str {
        &self.acp_session_id
    }
    fn closed(&self) -> Promise<()> {
        self.closed.promise()
    }
    fn terminated(&self) -> Option<Promise<Result<()>>> {
        let (closed, takes) = (self.closed.promise(), self.script.takes_to_end.get());
        Some(Promise::spawn(async move {
            closed.await;
            tokio::time::sleep(takes).await;
            Ok(())
        }))
    }
    fn own_tools_none(&self) -> bool {
        !self.script.keeps_own_tools
    }
    async fn prompt(&self, input: PromptInput, options: PromptOptions) -> Result<TurnResult> {
        let text = match input {
            PromptInput::Text(text) => text,
            PromptInput::Blocks(blocks) => orrery_js::json::stringify(&orrery_js::json::to_value(&blocks)),
        };
        self.record.prompts.borrow_mut().push(text);
        let steps = {
            let turns = self.script.turns.borrow();
            let turn = self
                .turn
                .replace(self.turn.get() + 1)
                .min(turns.len().saturating_sub(1));
            turns.get(turn).cloned().unwrap_or_default()
        };
        let stop = Rc::new(AbortController::new());
        *self.cancel.borrow_mut() = Some(stop.clone());
        let abort = stop.clone();
        let _abort = options
            .signal
            .as_ref()
            .map(|signal| signal.on_abort(move |_| abort.abort_default()));
        let (closed, abort) = (self.closed.promise(), stop.clone());
        orrery_base::spawn(async move {
            closed.await;
            abort.abort_default();
        });
        let played = self.play(&stop, steps).await;
        *self.cancel.borrow_mut() = None;
        played?;
        Ok(TurnResult {
            stop_reason: if stop.signal().aborted() {
                StopReason::Cancelled
            } else {
                StopReason::EndTurn
            },
            timed_out: false,
            duration_ms: 0,
            cancel: None,
            fork_point: None,
            final_answer: None,
        })
    }
    fn on_update(&self, listener: UpdateListener) -> Subscription {
        self.updates.subscribe(listener)
    }
    fn config_options(&self) -> Vec<SessionConfigOption> {
        let option = self.script.model.map(|model| {
            json!({
                "type": "select",
                "id": "model",
                "name": "Model",
                "category": "model",
                "currentValue": model,
                "options": [{ "value": model, "name": model }],
            })
        });
        let option = option.map(|option| orrery_js::json::from_value(option).expect("a config option"));
        option.into_iter().collect()
    }
    async fn set_config_option(&self, _: &str, _: ConfigOptionValue) -> Result<Vec<SessionConfigOption>> {
        Ok(Vec::new())
    }
    async fn cancel(&self) -> Result<()> {
        if let Some(turn) = &*self.cancel.borrow() {
            turn.abort_default();
        }
        Ok(())
    }
    async fn close(&self) -> Result<()> {
        if !self.record.closed.replace(true) {
            self.closed.resolve(());
        }
        Ok(())
    }
}
