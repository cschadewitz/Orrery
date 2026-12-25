//! Tool-only sessions (#1881): which routes can open an agent with no tools of its own, and the
//! refusal for those that cannot.
//!
//! The coordinator's host session (ADR 0014) must have no command, edit, read, search or network
//! of the agent's own: every tool its model has must be one Orrery serves it. That is a property of
//! the route, not of a policy. A deny-all permission policy decides only the calls a route lets
//! Orrery see (an ACP agent runs many of its tools without asking, and a hook covers what it
//! hooks), and an empty working directory still leaves the rest of the machine readable. So a
//! route qualifies only when it removes the agent's own tools at the agent itself, and says so on
//! the session it opened (`AgentSession::own_tools_none`).
//!
//! One route can, experimentally and under conditions; the others never do:
//!
//! - `acp` (any ACP adapter): the agent runs its own tools in its own process; Orrery sees the
//!   calls it asks about, its `fs/*` requests and, with the experimental pre-tool hook, what that
//!   hook covers. None of that takes a tool away.
//! - `claude-agent-sdk` can (#1904) only with the `coordinator` incubating flag and the route's own
//!   experimental setting both on, and only on Orrery's own machine. Claude Code then starts with no
//!   built-in tools (the SDK's `tools: []`), no settings files, plugins or subagents, and only the
//!   session's in-process servers; those answer nothing until Claude Code's `system/init` has shown
//!   exactly them, every report is checked, and every other tool is denied per call
//!   (`claude-sdk/tool-only.ts`). The session reports `own_tools_none`. This is proven against a
//!   stand-in for Claude Code only; it is not a qualified host until the separate proof against an
//!   installed Claude Code passes.
//! - `codex-app-server`: Codex's shell and patch tools are built in. A sandbox narrows where they
//!   reach; it does not remove them.
//! - `orrery-daemon`: the steps run on another daemon's own agents, whose tools are not this
//!   daemon's to take away.

use orrery_base::{ErrorCode, OrreryError, json};
use orrery_model::{AgentDriver, AgentSpec, AgentType};

/// `details.reason` of the refusal.
pub const TOOL_ONLY_UNAVAILABLE: &str = "tool-only-unavailable";

/// What a route's tool-only session depends on beyond the route itself. Each defaults to off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ToolOnlyConditions {
    /// The `coordinator` incubating flag is on.
    pub coordinator: bool,
    /// The Claude Agent SDK route's experimental setting is on.
    pub claude_sdk: bool,
    /// The agent runs on Orrery's own machine.
    pub local: bool,
}

/// Why `agent`'s route cannot open a session with no tools of its own under `conditions`, or
/// `None` when it can. With no conditions given, every route refuses.
pub fn tool_only_refusal(agent: &AgentSpec, conditions: ToolOnlyConditions) -> Option<OrreryError> {
    let (route, why) = match (agent.r#type, agent.driver) {
        (AgentType::OrreryDaemon, _) => (
            "orrery-daemon",
            "its steps run on another daemon's agents, whose own tools this daemon cannot take away",
        ),
        (AgentType::Acp, Some(AgentDriver::ClaudeAgentSdk)) => {
            let why = if !conditions.coordinator || !conditions.claude_sdk {
                "the Claude Agent SDK route hosts one only with the coordinator incubating flag and the route's \
                 experimental setting both on"
            } else if !conditions.local {
                "the Claude Agent SDK route hosts one only on Orrery's own machine"
            } else {
                return None;
            };
            ("claude-agent-sdk", why)
        }
        (AgentType::Acp, Some(AgentDriver::CodexAppServer)) => (
            "codex-app-server",
            "Codex's shell and patch tools are built in; a sandbox narrows them but does not take them away",
        ),
        (AgentType::Acp, Some(AgentDriver::Acp) | None) => (
            "acp",
            "an ACP agent runs its own tools in its own process, and a policy that denies their calls does not take \
             them away",
        ),
    };
    Some(
        OrreryError::new(
            ErrorCode::NotSupported,
            format!(
                "agent {} cannot host a tool-only session: {why}. Name an agent whose route removes its own tools in \
                 coordinator.agent.",
                agent.id
            ),
        )
        .with_details(json!({ "reason": TOOL_ONLY_UNAVAILABLE, "agentId": agent.id, "route": route })),
    )
}

/// The refusal for a route that never hosts a tool-only session (an ACP agent's, say).
pub fn tool_only_refused(agent: &AgentSpec) -> OrreryError {
    tool_only_refusal(agent, ToolOnlyConditions::default()).unwrap_or_else(|| {
        OrreryError::new(
            ErrorCode::NotSupported,
            format!("agent {} cannot host a tool-only session here", agent.id),
        )
        .with_details(json!({ "reason": TOOL_ONLY_UNAVAILABLE, "agentId": agent.id }))
    })
}
