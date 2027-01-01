//! Live controls and diagnostics of a running agent session (#1144, #1181).
//!
//! A session that can be steered while it runs offers `AgentSession::live_controls`. The Claude
//! Agent SDK route (#1144) and the Codex app-server route (#1181) do; an ACP session leaves it out,
//! and a caller reads its absence as "nothing to control". Each route lists the controls it takes in
//! `kinds`: a control outside them is refused. No control on any route changes an approval policy,
//! an approvals reviewer or a sandbox.
//!
//! Everything here is Orrery's own shape. Text that came from the agent (a command's description, a
//! task's description, a model's name) is cleaned and cut before it is put here, and is only ever a
//! label: no control takes it back, and no error quotes it.
//!
//! From packages/agents/src/live-controls.ts.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::Result;
use serde::{Deserialize, Serialize};

/// The permission modes a person may switch a live session to. Never `bypassPermissions`,
/// `dontAsk` or `auto`, whose calls would not all reach Orrery's policy; and not `acceptEdits`
/// either, for the same reason (Claude Code would accept edits without asking Orrery).
pub const LIVE_PERMISSION_MODES: [LivePermissionMode; 2] = [LivePermissionMode::Default, LivePermissionMode::Plan];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LivePermissionMode {
    Default,
    Plan,
}

impl LivePermissionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            LivePermissionMode::Default => "default",
            LivePermissionMode::Plan => "plan",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", rename_all_fields = "camelCase")]
pub enum LiveSessionControl {
    /// Run on `model` from the next model call on, in the running turn too.
    Model {
        model: String,
    },
    PermissionMode {
        mode: LivePermissionMode,
    },
    /// Stop a background task (a backgrounded shell command, terminal or subagent) the session reported.
    StopTask {
        task_id: String,
    },
    /// Reconnect one of the MCP servers Orrery gave the session.
    McpReconnect {
        server: String,
    },
    /// Turn one of the MCP servers Orrery gave the session off, or back on.
    McpEnabled {
        server: String,
        enabled: bool,
    },
    /// Run on reasoning `effort` from the next turn on (Codex, #1181). One the model lists only.
    Effort {
        effort: String,
    },
    /// A person's guidance into the running turn, or with the next prompt when none runs (Codex,
    /// #1174). The record never repeats the text.
    Steer {
        text: String,
    },
}

impl LiveSessionControl {
    pub fn kind(&self) -> LiveSessionControlKind {
        match self {
            LiveSessionControl::Model { .. } => LiveSessionControlKind::Model,
            LiveSessionControl::PermissionMode { .. } => LiveSessionControlKind::PermissionMode,
            LiveSessionControl::StopTask { .. } => LiveSessionControlKind::StopTask,
            LiveSessionControl::McpReconnect { .. } => LiveSessionControlKind::McpReconnect,
            LiveSessionControl::McpEnabled { .. } => LiveSessionControlKind::McpEnabled,
            LiveSessionControl::Effort { .. } => LiveSessionControlKind::Effort,
            LiveSessionControl::Steer { .. } => LiveSessionControlKind::Steer,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LiveSessionControlKind {
    Model,
    PermissionMode,
    StopTask,
    McpReconnect,
    McpEnabled,
    Effort,
    Steer,
}

impl LiveSessionControlKind {
    pub fn as_str(self) -> &'static str {
        match self {
            LiveSessionControlKind::Model => "model",
            LiveSessionControlKind::PermissionMode => "permission-mode",
            LiveSessionControlKind::StopTask => "stop-task",
            LiveSessionControlKind::McpReconnect => "mcp-reconnect",
            LiveSessionControlKind::McpEnabled => "mcp-enabled",
            LiveSessionControlKind::Effort => "effort",
            LiveSessionControlKind::Steer => "steer",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveSessionControlOutcome {
    /// One line for the run log, in Orrery's words: what changed, with the ids that were asked for.
    pub record: String,
    /// For `steer` (#1887): where the words went, as the route itself answered (`SteerResult`). A
    /// route that cannot tell leaves it out, and a caller reads that as `unknown`, never `steered`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<SteerDelivery>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SteerDelivery {
    Steered,
    NextPrompt,
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveModelChoice {
    pub value: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveCommand {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argument_hint: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LiveContextCategory {
    /// Claude Code's stable row id, when it gives one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    pub tokens: f64,
    pub kind: LiveContextCategoryKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LiveContextCategoryKind {
    Used,
    Free,
    Buffer,
    Deferred,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveContextUsage {
    pub total_tokens: f64,
    pub max_tokens: f64,
    pub percentage: f64,
    pub categories: Vec<LiveContextCategory>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LiveMcpServerState {
    Connected,
    Failed,
    NeedsAuth,
    Pending,
    Disabled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveMcpServer {
    pub name: String,
    pub status: LiveMcpServerState,
    /// How many tools it offers, when connected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<i64>,
}

/// One hook the agent reports it runs (Codex's `hooks/list`, #1181): Orrery's own, on this route.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveHook {
    /// The event it runs on, such as `preToolUse`.
    pub event: String,
    /// Where it comes from, such as `sessionFlags` for the hook Orrery gave the session.
    pub source: String,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveTask {
    pub task_id: String,
    pub r#type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// What a live session reports about itself. A part the agent could not answer in time is left out
/// and named in `unavailable`, so one slow part does not hide the rest.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveSessionDiagnostics {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// The permission mode the agent last reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    /// The modes a person may switch to ([`LIVE_PERMISSION_MODES`]).
    pub permission_modes: Vec<LivePermissionMode>,
    pub turn_running: bool,
    pub models: Vec<LiveModelChoice>,
    pub commands: Vec<LiveCommand>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<LiveContextUsage>,
    pub mcp_servers: Vec<LiveMcpServer>,
    pub tasks: Vec<LiveTask>,
    /// Set when the agent did not say which tasks run (#1652): `tasks` is then empty and means nothing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tasks_unavailable: bool,
    /// The reasoning efforts the current model takes (`effort` control), when the agent lists them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub efforts: Option<Vec<String>>,
    /// The hooks the agent runs, on a route that reports them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hooks: Option<Vec<LiveHook>>,
    /// When a model or effort switch takes effect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings_apply: Option<LiveSettingsApply>,
    pub unavailable: Vec<LiveDiagnosticsPart>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LiveSettingsApply {
    /// The running turn too (Claude).
    Now,
    /// Codex's stable protocol applies them at the next turn.
    NextTurn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LiveDiagnosticsPart {
    Commands,
    Context,
    McpServers,
    Models,
    Hooks,
}

/// Whom a control is for (#1181, Cal on PR 1639). A pooled session passes from step to step, and a
/// control is the step's: `held` says whether that step still holds the session, and a control
/// whose step let go while it was being read or applied changes nothing more.
#[derive(Clone)]
pub struct LiveControlScope {
    pub held: Rc<dyn Fn() -> bool>,
}

/// One setting a step's controls changed, put back for the next step.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveSettingRestored {
    pub kind: LiveSettingKind,
    /// Orrery's own line for the run log.
    pub record: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LiveSettingKind {
    Model,
    Effort,
    PermissionMode,
    McpEnabled,
    /// Guidance the step queued for its next prompt, dropped unsent when the step let go.
    Steer,
}

/// The settings a step's controls may change, as they were when the step took the session. A step's
/// model and effort switches are the step's own: `restore` puts them back before another step is
/// handed the session, and says what it put back. So is guidance it queued for its next prompt
/// (#1174): `restore` drops what is still unsent. It compares the settings with the checkpoint, so a
/// caller calls it whenever a step lets go, whether or not any control succeeded: a refused control
/// may have changed a setting all the same. One that cannot put a setting back stops the session
/// rather than hand it on.
#[async_trait(?Send)]
pub trait LiveSettingsCheckpoint {
    async fn restore(&self) -> Result<Vec<LiveSettingRestored>>;
}

#[async_trait(?Send)]
pub trait LiveSessionControls {
    /// Which controls the session takes.
    fn kinds(&self) -> &[LiveSessionControlKind];
    async fn diagnostics(&self) -> Result<LiveSessionDiagnostics>;
    /// Apply one control. Refused with an `OrreryError` that quotes nothing the agent said, and
    /// refused without any further change when `scope` says its step let go of the session.
    async fn apply(
        &self,
        control: LiveSessionControl,
        scope: Option<LiveControlScope>,
    ) -> Result<LiveSessionControlOutcome>;
    /// The step-scoped settings now, for `restore` when the step lets go (a route without any
    /// leaves it out).
    fn checkpoint(&self) -> Option<Rc<dyn LiveSettingsCheckpoint>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn controls_have_the_shapes_the_app_sends() {
        for (control, value) in [
            (
                LiveSessionControl::StopTask { task_id: "t1".into() },
                json!({"kind": "stop-task", "taskId": "t1"}),
            ),
            (
                LiveSessionControl::PermissionMode {
                    mode: LivePermissionMode::Plan,
                },
                json!({"kind": "permission-mode", "mode": "plan"}),
            ),
            (
                LiveSessionControl::McpEnabled {
                    server: "s".into(),
                    enabled: false,
                },
                json!({"kind": "mcp-enabled", "server": "s", "enabled": false}),
            ),
        ] {
            assert_eq!(serde_json::to_value(&control).unwrap(), value);
            assert_eq!(value["kind"], control.kind().as_str());
            assert_eq!(serde_json::from_value::<LiveSessionControl>(value).unwrap(), control);
        }
    }
}
