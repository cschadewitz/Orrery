//! An agent session played by the test.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Listeners, LocalBoxFuture, OrreryError, Promise, Resolver, Result, Subscription};
use orrery_contracts::agents::live_controls::LiveSessionControls;
use orrery_contracts::agents::{
    AgentOwnMemoryRecord, AgentSession, CommandOptions, CommandResult, CommandRunner, ConfigOptionValue,
    FileCheckpoints, HookTelemetrySource, PromptInput, PromptOptions, SessionConfigOption, SessionPromptCapabilities,
    SessionUpdateEvent, Steering, TurnResult, UpdateListener,
};

type OnPrompt = Box<dyn Fn(PromptInput, PromptOptions) -> LocalBoxFuture<'static, Result<TurnResult>>>;
type OnConfig = Box<dyn Fn(&str, ConfigOptionValue) -> Result<Vec<SessionConfigOption>>>;
type OnCommand = Box<dyn Fn(Vec<String>, CommandOptions) -> LocalBoxFuture<'static, Result<CommandResult>>>;

/// A session that has only what a session must have. Set the fields a test needs before it shares
/// the session.
pub struct FakeSession {
    pub id: String,
    pub agent_id: String,
    pub cwd: String,
    pub live_controls: Option<Rc<dyn LiveSessionControls>>,
    /// Takes text into a running turn.
    pub steering: Option<Rc<dyn Steering>>,
    /// The names of the local MCP servers it says it serves its agent.
    pub served_local_mcp_servers: Option<Vec<String>>,
    pub file_checkpoints: Option<Rc<dyn FileCheckpoints>>,
    /// What its own hook says of each tool call. It is finished when the session closes.
    pub hook_telemetry: Option<Rc<dyn HookTelemetrySource>>,
    /// Answers a prompt. Without it a prompt fails.
    pub on_prompt: Option<OnPrompt>,
    /// Runs a command. Without it the session cannot run one.
    pub on_command: Option<OnCommand>,
    /// Hears a cancel.
    pub on_cancel: Option<Box<dyn Fn()>>,
    /// Answers a close. The session is then closed only by `disconnect`.
    pub on_close: Option<Box<dyn Fn() -> Result<()>>>,
    /// How often it was closed.
    pub closes: Cell<usize>,
    /// Settles once its process is gone. `None` for a session that owns no process.
    pub terminated: Option<Promise<Result<()>>>,
    pub prompt_capabilities: Option<SessionPromptCapabilities>,
    pub own_memory: Option<AgentOwnMemoryRecord>,
    /// It can be asked for a final answer of a given shape.
    pub structured_output: bool,
    /// It can run the agent's own code review.
    pub code_review: bool,
    /// The options it says it has.
    pub config_options: RefCell<Vec<SessionConfigOption>>,
    /// Answers a change of an option. Without it nothing changes.
    pub on_config: Option<OnConfig>,
    /// The turn it says is running.
    pub active_turn: RefCell<Option<String>>,
    /// Hears what `updates.emit` sends.
    pub updates: Listeners<SessionUpdateEvent>,
    closed: Resolver<()>,
}

impl FakeSession {
    pub fn new(id: &str, agent_id: &str) -> Self {
        FakeSession {
            id: id.to_owned(),
            agent_id: agent_id.to_owned(),
            cwd: "/work".to_owned(),
            live_controls: None,
            steering: None,
            served_local_mcp_servers: None,
            file_checkpoints: None,
            hook_telemetry: None,
            on_prompt: None,
            on_command: None,
            on_cancel: None,
            on_close: None,
            closes: Cell::new(0),
            terminated: None,
            prompt_capabilities: None,
            own_memory: None,
            structured_output: false,
            code_review: false,
            config_options: RefCell::default(),
            on_config: None,
            active_turn: RefCell::default(),
            updates: Listeners::new(),
            closed: Promise::with_resolver().1,
        }
    }

    /// Its connection ends.
    pub fn disconnect(&self) {
        self.closed.resolve(());
    }
}

#[async_trait(?Send)]
impl CommandRunner for FakeSession {
    async fn run_command(&self, command: &[String], options: CommandOptions) -> Result<CommandResult> {
        match &self.on_command {
            Some(on_command) => on_command(command.to_vec(), options).await,
            None => Err(OrreryError::plain("this session was given a command it did not expect")),
        }
    }
}

#[async_trait(?Send)]
impl AgentSession for FakeSession {
    fn id(&self) -> &str {
        &self.id
    }
    fn agent_id(&self) -> &str {
        &self.agent_id
    }
    fn host_id(&self) -> &str {
        "local"
    }
    fn cwd(&self) -> &str {
        &self.cwd
    }
    fn acp_session_id(&self) -> &str {
        &self.id
    }
    fn closed(&self) -> Promise<()> {
        self.closed.promise()
    }
    fn terminated(&self) -> Option<Promise<Result<()>>> {
        self.terminated.clone()
    }
    fn prompt_capabilities(&self) -> Option<SessionPromptCapabilities> {
        self.prompt_capabilities
    }
    fn own_memory(&self) -> Option<&AgentOwnMemoryRecord> {
        self.own_memory.as_ref()
    }
    fn structured_output(&self) -> bool {
        self.structured_output
    }
    fn code_review(&self) -> bool {
        self.code_review
    }
    fn command_runner(&self) -> Option<&dyn CommandRunner> {
        self.on_command.is_some().then_some(self)
    }
    async fn prompt(&self, input: PromptInput, options: PromptOptions) -> Result<TurnResult> {
        match &self.on_prompt {
            Some(on_prompt) => on_prompt(input, options).await,
            None => Err(OrreryError::plain("this session was given a prompt it did not expect")),
        }
    }
    fn steering(&self) -> Option<&dyn Steering> {
        self.steering.as_deref()
    }
    fn served_local_mcp_servers(&self) -> Option<Vec<String>> {
        self.served_local_mcp_servers.clone()
    }
    fn active_turn_id(&self) -> Option<String> {
        self.active_turn.borrow().clone()
    }
    fn on_update(&self, listener: UpdateListener) -> Subscription {
        self.updates.subscribe(listener)
    }
    fn config_options(&self) -> Vec<SessionConfigOption> {
        self.config_options.borrow().clone()
    }
    fn live_controls(&self) -> Option<Rc<dyn LiveSessionControls>> {
        self.live_controls.clone()
    }
    fn file_checkpoints(&self) -> Option<Rc<dyn FileCheckpoints>> {
        self.file_checkpoints.clone()
    }
    fn hook_telemetry(&self) -> Option<Rc<dyn HookTelemetrySource>> {
        self.hook_telemetry.clone()
    }
    async fn set_config_option(&self, id: &str, value: ConfigOptionValue) -> Result<Vec<SessionConfigOption>> {
        match &self.on_config {
            Some(on_config) => on_config(id, value),
            None => Ok(Vec::new()),
        }
    }
    async fn cancel(&self) -> Result<()> {
        if let Some(on_cancel) = &self.on_cancel {
            on_cancel();
        }
        Ok(())
    }
    async fn close(&self) -> Result<()> {
        self.closes.set(self.closes.get() + 1);
        if let Some(telemetry) = &self.hook_telemetry {
            telemetry.finish().await;
        }
        if let Some(on_close) = &self.on_close {
            return on_close();
        }
        self.disconnect();
        Ok(())
    }
}
