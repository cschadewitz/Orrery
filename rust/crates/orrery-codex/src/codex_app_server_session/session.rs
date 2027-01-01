//! The session as the engine sees it.

use std::future::Future;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, OrreryError, Promise, Result, Subscription};
use orrery_contracts::agents::{
    AgentSession, CommandOptions, CommandResult, CommandRunner, ConfigOptionValue, ConversationRewind, ForkedFrom,
    LiveSessionControls, PromptInput, PromptOptions, ReportListener, SessionConfigOption, SessionPromptCapabilities,
    SteerOptions, SteerResult, Steering, TurnResult, UpdateListener,
};
use orrery_guards::memory_tool_names::ORRERY_MEMORY_SERVER;
use orrery_guards::peer_tools::ORRERY_PEERS_SERVER;
use orrery_guards::secrets::redact_error;
use orrery_model::generated::model_agent::SessionConfigOptionSelectOptions;
use serde_json::json;

use crate::start::start;

use super::config_options::{MODEL_OPTION, read_config_options};
use super::live_controls::CodexLiveControls;
use super::state::Session;
use super::steer::Guidance;

/// Runs a call to its end whether or not its caller waits, its failure without the session's
/// secrets.
pub(super) fn redacted<T: Clone + 'static, W>(
    session: &Rc<Session>,
    work: impl FnOnce(Rc<Session>) -> W,
) -> Promise<Result<T>>
where
    W: Future<Output = Result<T>> + 'static,
{
    let (called, work) = (session.clone(), work(session.clone()));
    start(async move { work.await.map_err(|error| redact_error(error, &called.values())) })
}

/// A session on a Codex app-server: [`super::open::open_codex_app_server_session`] opens one.
pub struct CodexAppServerSession {
    session: Rc<Session>,
    thread_id: String,
    /// The workspace roots Codex reported for the thread at the open, checked (#1175).
    workspace_roots: Vec<String>,
    forked_from: Option<ForkedFrom>,
}

impl CodexAppServerSession {
    pub(super) fn new(session: Rc<Session>, workspace_roots: Vec<String>) -> Self {
        CodexAppServerSession {
            thread_id: session.thread_id(),
            workspace_roots,
            forked_from: session.opts().fork.as_ref().map(|fork| ForkedFrom {
                session_id: fork.session_id.clone(),
                at: Some(fork.at.clone()),
            }),
            session,
        }
    }
}

impl Session {
    async fn choose_option(&self, config_id: &str, value: &ConfigOptionValue) -> Result<Vec<SessionConfigOption>> {
        let refuse = |why: String| {
            OrreryError::new(ErrorCode::AgentProtocol, format!("agent '{}' {why}", self.agent_id()))
                .with_details(json!({ "configId": config_id, "value": value.to_json() }))
        };
        let offered = self.config_options.borrow().iter().find_map(|option| match option {
            SessionConfigOption::Select(select) if select.id == config_id => Some(match &select.options {
                SessionConfigOptionSelectOptions::Options(options) => options.clone(),
                SessionConfigOptionSelectOptions::Groups(groups) => {
                    groups.iter().flat_map(|group| group.options.iter().cloned()).collect()
                }
            }),
            SessionConfigOption::Select(_) | SessionConfigOption::Boolean(_) => None,
        });
        let (Some(offered), ConfigOptionValue::Choice(choice)) = (offered, value) else {
            return Err(refuse(format!(
                "has no option {config_id} that takes {}",
                value.to_js_string()
            )));
        };
        if !offered.iter().any(|option| &option.value == choice) {
            return Err(refuse(format!("does not offer {choice} for {config_id}")));
        }
        let setting = if config_id == MODEL_OPTION {
            &self.model
        } else {
            &self.effort
        };
        *setting.borrow_mut() = Some(choice.clone());
        if let Some(c) = self.conn() {
            let (model, effort) = (self.model.borrow().clone(), self.effort.borrow().clone());
            let options = read_config_options(&c, model.as_deref(), effort.as_deref(), self.logger()).await;
            *self.config_options.borrow_mut() = options;
        }
        Ok(self.config_options.borrow().clone())
    }
}

#[async_trait(?Send)]
impl AgentSession for CodexAppServerSession {
    fn id(&self) -> &str {
        &self.session.setup.id
    }

    fn agent_id(&self) -> &str {
        self.session.agent_id()
    }

    fn forkable(&self) -> bool {
        true
    }

    fn host_id(&self) -> &str {
        self.session.opts().host.id()
    }

    fn cwd(&self) -> &str {
        &self.session.opts().cwd
    }

    fn acp_session_id(&self) -> &str {
        &self.thread_id
    }

    /// The last turn of the thread that is not running: Codex forks through no turn in progress.
    fn fork_point(&self) -> Option<String> {
        let running = self.session.active().and_then(|turn| turn.turn_id());
        let turns = self.session.turn_ids.borrow();
        let mut latest = turns.iter().rev();
        let last = latest.next()?;
        if running.as_ref() == Some(last) {
            return latest.next().cloned();
        }
        Some(last.clone())
    }

    fn workspace_roots(&self) -> Option<&[String]> {
        Some(&self.workspace_roots)
    }

    fn forked_from(&self) -> Option<&ForkedFrom> {
        self.forked_from.as_ref()
    }

    fn conversation_rewind(&self) -> Option<&dyn ConversationRewind> {
        Some(self)
    }

    fn closed(&self) -> Promise<()> {
        self.session.closed.clone()
    }

    fn terminated(&self) -> Option<Promise<Result<()>>> {
        Some(self.session.terminated.clone())
    }

    fn prompt_capabilities(&self) -> Option<SessionPromptCapabilities> {
        Some(SessionPromptCapabilities {
            embedded_context: false,
        })
    }

    fn structured_output(&self) -> bool {
        true
    }

    fn code_review(&self) -> bool {
        true
    }

    fn on_report(&self, listener: ReportListener) -> Option<Subscription> {
        Some(self.session.report_listeners.subscribe(listener))
    }

    fn served_local_mcp_servers(&self) -> Option<Vec<String>> {
        let declared = [
            (ORRERY_PEERS_SERVER, &self.session.peer_tools_declared),
            (ORRERY_MEMORY_SERVER, &self.session.memory_tools_declared),
        ];
        let served = declared.into_iter().filter(|(_, declared)| declared.get());
        Some(served.map(|(name, _)| name.to_owned()).collect())
    }

    async fn prompt(&self, input: PromptInput, options: PromptOptions) -> Result<TurnResult> {
        redacted(
            &self.session,
            |session| async move { session.prompt(input, options).await },
        )
        .await
    }

    fn command_runner(&self) -> Option<&dyn CommandRunner> {
        Some(self)
    }

    fn steering(&self) -> Option<&dyn Steering> {
        Some(self)
    }

    fn on_update(&self, listener: UpdateListener) -> Subscription {
        self.session.listeners.subscribe(listener)
    }

    fn config_options(&self) -> Vec<SessionConfigOption> {
        self.session.config_options.borrow().clone()
    }

    fn live_controls(&self) -> Option<Rc<dyn LiveSessionControls>> {
        Some(Rc::new(CodexLiveControls(self.session.clone())))
    }

    async fn set_config_option(&self, config_id: &str, value: ConfigOptionValue) -> Result<Vec<SessionConfigOption>> {
        let config_id = config_id.to_owned();
        redacted(&self.session, |session| async move {
            session.choose_option(&config_id, &value).await
        })
        .await
    }

    async fn cancel(&self) -> Result<()> {
        self.session.request_cancel("cancel requested");
        Ok(())
    }

    async fn close(&self) -> Result<()> {
        redacted(&self.session, |session| async move { session.terminate().await }).await
    }
}

#[async_trait(?Send)]
impl ConversationRewind for CodexAppServerSession {
    async fn rewind_conversation(&self, at: Option<&str>) -> Result<i64> {
        let at = at.map(str::to_owned);
        redacted(&self.session, |session| async move {
            session.rewind_conversation(at.as_deref()).await
        })
        .await
    }
}

#[async_trait(?Send)]
impl CommandRunner for CodexAppServerSession {
    async fn run_command(&self, command: &[String], options: CommandOptions) -> Result<CommandResult> {
        let command = command.to_vec();
        redacted(&self.session, |session| async move {
            session.run_command(&command, &options).await
        })
        .await
    }
}

#[async_trait(?Send)]
impl Steering for CodexAppServerSession {
    async fn steer(&self, text: &str, options: SteerOptions) -> Result<SteerResult> {
        let guidance = Guidance {
            signal: options.signal,
            scope: None,
            from: options.from,
            hold: options.hold_for_next,
        };
        let text = text.to_owned();
        redacted(&self.session, |session| async move {
            session.give_guidance(&text, guidance).await
        })
        .await
    }
}
