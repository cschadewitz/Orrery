//! Which agents can be asked a question, and by which route. Starts nothing.
//!
//! From packages/agents/src/ask-agent/agent.ts, with the types of asker.ts that a caller shares.

use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_guards::codex_image::{CODEX_VERIFIED_IMAGES, codex_image_target_for, pin};
use orrery_model::{AgentDriver, AgentSpec, AgentType, EnvValue, LOCAL_HOST_ID, PermissionDecision, PermissionPolicy};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AgentAskRoute {
    ClaudeAgentSdk,
    CodexAppServer,
    Acp,
}

impl AgentAskRoute {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeAgentSdk => "claude-agent-sdk",
            Self::CodexAppServer => "codex-app-server",
            Self::Acp => "acp",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        [Self::ClaudeAgentSdk, Self::CodexAppServer, Self::Acp]
            .into_iter()
            .find(|route| route.as_str() == name)
    }
}

/// Whose bill a question goes on: the person's plan, an API key, or not known.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AgentAskAccount {
    Plan,
    ApiKey,
    #[default]
    Unknown,
}

impl AgentAskAccount {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::ApiKey => "api-key",
            Self::Unknown => "unknown",
        }
    }
}

/// The one session a question goes to, as it stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AskedSession {
    /// The route took every tool of the agent's own away. Otherwise the agent still has them, and may
    /// have used one before Orrery heard of it.
    pub own_tools_none: bool,
    pub account: AgentAskAccount,
}

pub fn ask_route(agent: &AgentSpec) -> AgentAskRoute {
    match agent.driver {
        Some(AgentDriver::ClaudeAgentSdk) => AgentAskRoute::ClaudeAgentSdk,
        Some(AgentDriver::CodexAppServer) => AgentAskRoute::CodexAppServer,
        Some(AgentDriver::Acp) | None => AgentAskRoute::Acp,
    }
}

/// Whether Orrery starts this route's agents on such a machine at all: Codex needs a build Orrery has
/// verified for it. `platform` and `arch` are Node's names.
pub fn ask_route_runs_on(route: AgentAskRoute, platform: &str, arch: &str) -> bool {
    if route != AgentAskRoute::CodexAppServer {
        return true;
    }
    let target = codex_image_target_for(platform, arch);
    CODEX_VERIFIED_IMAGES
        .iter()
        .any(|(_, images)| pin(images, &target).is_some())
}

/// The agent as these sessions use it, or the refusal of one that cannot be asked.
pub fn askable_agent(agent: &AgentSpec) -> Result<AgentSpec> {
    let refuse = |why: &str| {
        Err(OrreryError::new(
            ErrorCode::NotSupported,
            format!("agent {} cannot be asked a question: {why}", agent.id),
        )
        .with_details(json!({ "agentId": agent.id })))
    };
    if agent.r#type != AgentType::Acp {
        return refuse("its steps run on another daemon");
    }
    if agent.host_id != LOCAL_HOST_ID {
        return refuse("it runs on another machine");
    }
    if agent.env.values().any(|value| matches!(value, EnvValue::SecretRef(_))) {
        return refuse("its env uses secret references");
    }
    Ok(AgentSpec {
        command: agent.command.clone(),
        args: agent.args.clone(),
        env: agent.env.clone(),
        driver: agent.driver,
        cancel_grace_ms: 1_000,
        ..AgentSpec::new(
            agent.id.clone(),
            PermissionPolicy {
                default: Some(PermissionDecision::Deny),
                rules: Vec::new(),
            },
        )
    })
}
