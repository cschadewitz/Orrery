//! Hooks (#1939, experimental flag `hooks`; docs/hooks.md "Layering and coverage"): the seam through
//! which an owner's `tool.pre` and `permission.request` hooks reach the routes that decide tool calls
//! in Orrery's own process. A session is handed a [`ToolHooks`] (the engine's `HookToolGate`, or a
//! test's). What makes its answer safe is enforced beside the policy, in `orrery-guards`.
//!
//! From packages/agents/src/tool-hooks.ts.

use async_trait::async_trait;
use orrery_base::{AbortSignal, Result};
use serde::{Deserialize, Serialize};

use super::model::PermissionBasis;

/// What a gate may answer at `tool.pre`, weakest first. There is no `allow`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolHookDecision {
    Continue,
    Ask,
    Deny,
}

impl ToolHookDecision {
    pub fn as_str(self) -> &'static str {
        match self {
            ToolHookDecision::Continue => "continue",
            ToolHookDecision::Ask => "ask",
            ToolHookDecision::Deny => "deny",
        }
    }
}

/// How a hook made a decision stricter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolHookStricter {
    Ask,
    Deny,
}

impl ToolHookStricter {
    pub fn as_str(self) -> &'static str {
        match self {
            ToolHookStricter::Ask => "ask",
            ToolHookStricter::Deny => "deny",
        }
    }
}

/// A hook that made a decision stricter, as `agent.permission.rule.hooks` records it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolHookEntry {
    pub hook_ref: String,
    pub hook_id: String,
    pub decision: ToolHookStricter,
}

/// A tool call as `tool.pre` and `permission.request` hooks are shown it (before redaction).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolHookCall {
    pub tool_call_id: Option<String>,
    /// The tool's own name where the route knows it (`Bash`, `mcp__s__t`), else its title.
    pub tool: String,
    pub kind: String,
    pub title: String,
    /// As the agent gave them; the envelope builder makes them workspace-relative.
    pub paths: Vec<String>,
    /// What decided Orrery's answer (`agent.permission.rule.basis`).
    pub basis: PermissionBasis,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolPreQuery {
    pub call: ToolHookCall,
    /// Orrery's decision before any hook: never a deny.
    pub decision: ToolPreDecision,
}

/// The decisions a `tool.pre` hook is asked about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolPreDecision {
    Allow,
    Ask,
}

impl ToolPreDecision {
    pub fn as_str(self) -> &'static str {
        match self {
            ToolPreDecision::Allow => "allow",
            ToolPreDecision::Ask => "ask",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolPreAnswer {
    pub decision: ToolHookDecision,
    /// The hooks that answered `ask` or `deny`.
    pub hooks: Option<Vec<ToolHookEntry>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionRequestOption {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionRequestQuery {
    pub call: ToolHookCall,
    /// The one-time options the person is offered.
    pub options: Vec<PermissionRequestOption>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionRequestDecision {
    Continue,
    Deny,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionRequestAnswer {
    pub decision: PermissionRequestDecision,
    /// The hooks that answered `deny`.
    pub hooks: Option<Vec<ToolHookEntry>>,
}

/// A hook named in a session refusal (`coverage: required`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolHookName {
    pub hook_ref: String,
    pub hook_id: String,
}

/// The user hooks a session's tool calls are shown to.
#[async_trait(?Send)]
pub trait ToolHooks {
    /// The longest `tool_pre` or `permission_request` may take, in milliseconds: every hook's
    /// timeout that could run, plus grace. Past it the answer counts as the event's failure decision.
    fn deadline_ms(&self) -> i64;
    /// Hooks on `tool.pre` that set `coverage: required`: a session is refused unless its route
    /// shows them every class of call in `TOOL_CALL_CLASSES` or proves the class absent
    /// (`tool_hook_coverage`).
    fn required_coverage(&self) -> &[ToolHookName] {
        &[]
    }
    async fn tool_pre(&self, query: ToolPreQuery, signal: AbortSignal) -> Result<ToolPreAnswer>;
    /// The hooks on `permission.request`, when the owner has any.
    fn permission_request(&self) -> Option<&dyn PermissionRequestHooks> {
        None
    }
}

#[async_trait(?Send)]
pub trait PermissionRequestHooks {
    async fn permission_request(
        &self,
        query: PermissionRequestQuery,
        signal: AbortSignal,
    ) -> Result<PermissionRequestAnswer>;
}
