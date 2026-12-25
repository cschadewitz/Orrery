//! Claude's permission mode, pinned to Manual.
//!
//! The Claude ACP adapter (claude-agent-acp 0.109.1, `resolveInitialPermissionMode`) starts a session
//! in Claude Code's `auto` mode whenever no `permissions.defaultMode` is set, and a checkout or user
//! settings file can start it in `acceptEdits` or `bypassPermissions`. In those modes Claude Code
//! settles calls itself, so they never reach Orrery's permission policy as a
//! `session/request_permission`: an agent without Orrery's pre-tool hook ran a Bash command that
//! Orrery's policy denied, and Orrery was never asked. So a recognized Claude session runs in `default`
//! (Manual), where Claude Code asks about what its own rules do not settle:
//!
//! - at open, the session is switched to `default` when it starts in another mode, and refused when the
//!   adapter does not offer it or does not take it;
//! - Orrery never switches it to another mode (`set_config_option("mode", …)` is refused);
//! - before each prompt, a session found in another mode (the agent changed it itself) is switched
//!   back, or the prompt is refused.
//!
//! This is narrower than the hook's guarantee: Claude Code's native rules still settle calls in Manual,
//! and a mode the agent changes during a turn is only seen at the next prompt. That every call reaches
//! Orrery is the native hook's assurance (`orrery_guards::native_tool_hook_session`), not this pin's. A
//! loaded session (`session/load`) is pinned the same way as a new one.
//!
//! The adapter is recognised by what it says at `initialize`, not by the configured command.

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_contracts::agents::model::SessionConfigOption;
use orrery_contracts::agents::{
    AgentSession, ConfigOptionValue, PromptInput, PromptOptions, SessionLayer, SessionMeta, TurnResult,
};
use orrery_guards::native_tool_hook_session::CLAUDE_ADAPTER_NAMES;
use orrery_model::agent::config_option_values;

use crate::providers::current_value;

pub const CLAUDE_PINNED_MODE: &str = "default";

fn mode_of(options: &[SessionConfigOption]) -> Option<&SessionConfigOption> {
    options
        .iter()
        .find(|option| option.id() == "mode" || option.category() == Some("mode"))
}

/// Notes, through a session's `session_meta`, whether the agent said at `initialize` that it is the
/// Claude adapter; [`ClaudeModePin::guard`] then pins the opened session's mode.
#[derive(Default)]
pub struct ClaudeModePin {
    claude: Rc<Cell<bool>>,
}

impl ClaudeModePin {
    pub fn new() -> Self {
        Self::default()
    }

    /// The `session_meta` for the session, around the one it already has, if any.
    pub fn session_meta(&self, inner: Option<SessionMeta>) -> SessionMeta {
        let claude = self.claude.clone();
        Rc::new(move |context| {
            let agent = context.agent_info.as_ref();
            claude.set(agent.is_some_and(|agent| CLAUDE_ADAPTER_NAMES.contains(&agent.name.as_str())));
            match &inner {
                Some(inner) => inner(context),
                None => Box::pin(async { Ok(None) }),
            }
        })
    }

    pub async fn guard(&self, session: Rc<dyn AgentSession>) -> Result<Rc<dyn AgentSession>> {
        if !self.claude.get() {
            return Ok(session);
        }
        if let Err(error) = pin_claude_mode(&*session).await {
            // Why it was refused matters more than how it ended.
            drop(session.close().await);
            return Err(error);
        }
        Ok(guard_claude_session(session))
    }
}

/// Switches the session to Manual when it is in another mode; fails when that cannot be done.
pub async fn pin_claude_mode(session: &dyn AgentSession) -> Result<()> {
    let pinned = ConfigOptionValue::Choice(CLAUDE_PINNED_MODE.to_owned());
    let refusal = |why: String| {
        OrreryError::new(
            ErrorCode::NotSupported,
            format!(
                "Claude session {why}; Orrery runs Claude only in mode '{CLAUDE_PINNED_MODE}' (Manual), where every \
                 call Claude Code does not settle by a rule is asked through Orrery's permission policy."
            ),
        )
    };
    let options = session.config_options();
    let Some(mode) = mode_of(&options) else {
        let refused = refusal("reports no permission mode".to_owned());
        return Err(refused.with_details(json!({ "agentId": session.agent_id() })));
    };
    let current = current_value(mode);
    if current == pinned {
        return Ok(());
    }
    let offered = config_option_values(mode);
    if !offered.iter().any(|offer| offer.value == CLAUDE_PINNED_MODE) {
        let refused = refusal(format!("does not offer mode '{CLAUDE_PINNED_MODE}'"));
        return Err(refused.with_details(json!({ "agentId": session.agent_id(), "mode": current.to_json() })));
    }
    let updated = session.set_config_option(mode.id(), pinned.clone()).await?;
    let updated = mode_of(&updated).map(current_value);
    if updated.as_ref() == Some(&pinned) {
        return Ok(());
    }
    let stayed = updated
        .as_ref()
        .map_or_else(|| "undefined".to_owned(), ConfigOptionValue::to_js_string);
    let mut details = json!({ "agentId": session.agent_id() });
    if let Some(updated) = updated {
        details["mode"] = updated.to_json();
    }
    let refused = refusal(format!(
        "stayed in mode '{stayed}' when Orrery set '{CLAUDE_PINNED_MODE}'"
    ));
    Err(refused.with_details(details))
}

/// The session with mode changes refused and the mode checked again before each prompt.
pub fn guard_claude_session(session: Rc<dyn AgentSession>) -> Rc<dyn AgentSession> {
    Rc::new(PinnedSession { session })
}

struct PinnedSession {
    session: Rc<dyn AgentSession>,
}

#[async_trait(?Send)]
impl SessionLayer for PinnedSession {
    fn inner(&self) -> &Rc<dyn AgentSession> {
        &self.session
    }

    async fn prompt(&self, input: PromptInput, options: PromptOptions) -> Result<TurnResult> {
        pin_claude_mode(&*self.session).await?;
        self.session.prompt(input, options).await
    }

    async fn set_config_option(&self, config_id: &str, value: ConfigOptionValue) -> Result<Vec<SessionConfigOption>> {
        let options = self.session.config_options();
        let is_mode = config_id == "mode" || mode_of(&options).is_some_and(|mode| mode.id() == config_id);
        if is_mode && value != ConfigOptionValue::Choice(CLAUDE_PINNED_MODE.to_owned()) {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                format!(
                    "Orrery does not switch Claude to mode '{}': in it Claude Code settles calls itself, without \
                     Orrery's permission policy.",
                    value.to_js_string()
                ),
            )
            .with_details(json!({ "agentId": self.session.agent_id(), "configId": config_id })));
        }
        self.session.set_config_option(config_id, value).await
    }
}
