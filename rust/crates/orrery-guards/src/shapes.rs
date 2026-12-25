//! Types several drivers share. ACP is moving them into `orrery_contracts::agents`; this module then
//! re-exports them from there.

use async_trait::async_trait;
use orrery_base::{AbortSignal, Result};
use orrery_model::permission::PermissionBasis;

/// What a gate may answer at `tool.pre`, weakest first. There is no `allow`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolHookDecision {
    Continue,
    Ask,
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolHookEntryDecision {
    Ask,
    Deny,
}

/// A hook that made a decision stricter, as `agent.permission.rule.hooks` records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolHookEntry {
    pub hook_ref: String,
    pub hook_id: String,
    pub decision: ToolHookEntryDecision,
}

/// A tool call as `tool.pre` and `permission.request` hooks are shown it (before redaction).
#[derive(Debug, Clone, PartialEq, Eq)]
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

/// Orrery's decision before any hook: never `deny`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolPreQueryDecision {
    Allow,
    Ask,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolPreQuery {
    pub call: ToolHookCall,
    pub decision: ToolPreQueryDecision,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolPreAnswer {
    pub decision: ToolHookDecision,
    /// The hooks that answered `ask` or `deny`.
    pub hooks: Vec<ToolHookEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionRequestOption {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionRequestQuery {
    pub call: ToolHookCall,
    /// The one-time options the person is offered.
    pub options: Vec<PermissionRequestOption>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionRequestAnswerDecision {
    Continue,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionRequestAnswer {
    pub decision: PermissionRequestAnswerDecision,
    /// The hooks that answered `deny`.
    pub hooks: Vec<ToolHookEntry>,
}

/// A hook named in a session refusal (`coverage: required`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolHookName {
    pub hook_ref: String,
    pub hook_id: String,
}

/// The user hooks a session's tool calls are shown to.
#[async_trait(?Send)]
pub trait ToolHooks {
    /// The longest `tool_pre` or `permission_request` may take, in milliseconds: every hook's timeout
    /// that could run, plus grace. Past it the answer counts as the event's failure decision.
    fn deadline_ms(&self) -> i64;
    /// Hooks on `tool.pre` that set `coverage: required`: a session is refused unless its route shows
    /// them every class of call in `TOOL_CALL_CLASSES` or proves the class absent (`tool_hook_coverage`).
    fn required_coverage(&self) -> &[ToolHookName] {
        &[]
    }
    async fn tool_pre(&self, query: ToolPreQuery, signal: AbortSignal) -> Result<ToolPreAnswer>;
    /// `permissionRequest`, when the gate has it.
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
