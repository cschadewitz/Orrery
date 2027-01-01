//! Generated from packages/protocol/src/live-sessions.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

pub const RUNS_LIVE_SESSION_METHOD: &str = "runs.liveSession";

pub const RUNS_CONTROL_SESSION_METHOD: &str = "runs.controlSession";

/// The most guidance one `steer` control carries (#1174).
pub const LIVE_STEER_MAX_BYTES: i64 = 16_384;

orrery_schema::string_enum! {
    /// The permission modes a person may set: never one whose calls skip Orrery's policy.
    pub enum LivePermissionMode {
        Default = "default",
        Plan = "plan",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum LiveSessionControlParam {
    Model(LiveSessionControlParamModel),
    PermissionMode(LiveSessionControlParamPermissionMode),
    StopTask(LiveSessionControlParamStopTask),
    McpReconnect(LiveSessionControlParamMcpReconnect),
    McpEnabled(LiveSessionControlParamMcpEnabled),
    Effort(LiveSessionControlParamEffort),
    Steer(LiveSessionControlParamSteer),
}

impl<'de> Deserialize<'de> for LiveSessionControlParam {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("model") => types::read(value).map(Self::Model),
            Some("permission-mode") => types::read(value).map(Self::PermissionMode),
            Some("stop-task") => types::read(value).map(Self::StopTask),
            Some("mcp-reconnect") => types::read(value).map(Self::McpReconnect),
            Some("mcp-enabled") => types::read(value).map(Self::McpEnabled),
            Some("effort") => types::read(value).map(Self::Effort),
            Some("steer") => types::read(value).map(Self::Steer),
            _ => Err(types::unknown_tag("LiveSessionControlParam", "kind", &value)),
        }
    }
}

impl LiveSessionControlParam {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Model(_) => "model",
            Self::PermissionMode(_) => "permission-mode",
            Self::StopTask(_) => "stop-task",
            Self::McpReconnect(_) => "mcp-reconnect",
            Self::McpEnabled(_) => "mcp-enabled",
            Self::Effort(_) => "effort",
            Self::Steer(_) => "steer",
        }
    }
}

impl From<LiveSessionControlParamModel> for LiveSessionControlParam {
    fn from(value: LiveSessionControlParamModel) -> Self {
        Self::Model(value)
    }
}

impl From<LiveSessionControlParamPermissionMode> for LiveSessionControlParam {
    fn from(value: LiveSessionControlParamPermissionMode) -> Self {
        Self::PermissionMode(value)
    }
}

impl From<LiveSessionControlParamStopTask> for LiveSessionControlParam {
    fn from(value: LiveSessionControlParamStopTask) -> Self {
        Self::StopTask(value)
    }
}

impl From<LiveSessionControlParamMcpReconnect> for LiveSessionControlParam {
    fn from(value: LiveSessionControlParamMcpReconnect) -> Self {
        Self::McpReconnect(value)
    }
}

impl From<LiveSessionControlParamMcpEnabled> for LiveSessionControlParam {
    fn from(value: LiveSessionControlParamMcpEnabled) -> Self {
        Self::McpEnabled(value)
    }
}

impl From<LiveSessionControlParamEffort> for LiveSessionControlParam {
    fn from(value: LiveSessionControlParamEffort) -> Self {
        Self::Effort(value)
    }
}

impl From<LiveSessionControlParamSteer> for LiveSessionControlParam {
    fn from(value: LiveSessionControlParamSteer) -> Self {
        Self::Steer(value)
    }
}

orrery_schema::string_enum! {
    pub enum LiveSessionControlKind {
        Model = "model",
        PermissionMode = "permission-mode",
        StopTask = "stop-task",
        McpReconnect = "mcp-reconnect",
        McpEnabled = "mcp-enabled",
        Effort = "effort",
        Steer = "steer",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveSessionDiagnosticsView {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    pub permission_modes: Vec<LivePermissionMode>,
    pub turn_running: bool,
    pub models: Vec<LiveSessionDiagnosticsViewModels>,
    pub commands: Vec<LiveSessionDiagnosticsViewCommands>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<LiveSessionDiagnosticsViewContext>,
    pub mcp_servers: Vec<LiveSessionDiagnosticsViewMcpServers>,
    pub tasks: Vec<LiveSessionDiagnosticsViewTasks>,
    /// 2.181: the agent did not list its tasks. Not a value of `unavailable`, which an older client refuses.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tasks_unavailable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub efforts: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hooks: Option<Vec<LiveSessionDiagnosticsViewHooks>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings_apply: Option<LiveSessionDiagnosticsViewSettingsApply>,
    pub unavailable: Vec<LiveSessionDiagnosticsViewUnavailable>,
}

impl LiveSessionDiagnosticsView {
    /// The fields without a default. The others have theirs.
    pub fn new(
        permission_modes: Vec<LivePermissionMode>,
        turn_running: bool,
        models: Vec<LiveSessionDiagnosticsViewModels>,
        commands: Vec<LiveSessionDiagnosticsViewCommands>,
        mcp_servers: Vec<LiveSessionDiagnosticsViewMcpServers>,
        tasks: Vec<LiveSessionDiagnosticsViewTasks>,
        unavailable: Vec<LiveSessionDiagnosticsViewUnavailable>,
    ) -> Self {
        Self {
            model: None,
            effort: None,
            permission_mode: None,
            permission_modes,
            turn_running,
            models,
            commands,
            context: None,
            mcp_servers,
            tasks,
            tasks_unavailable: false,
            efforts: None,
            hooks: None,
            settings_apply: None,
            unavailable,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveSessionView {
    pub step_run_id: String,
    pub session_id: String,
    pub agent_id: String,
    pub kinds: Vec<LiveSessionControlKind>,
    pub diagnostics: LiveSessionDiagnosticsView,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsLiveSessionParams {
    pub run_id: String,
    pub step_run_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsLiveSessionResult {
    pub session: Option<LiveSessionView>,
    pub as_of: String,
}

impl RunsLiveSessionResult {
    /// The fields without a default. The others have theirs.
    pub fn new(as_of: String) -> Self {
        Self { session: None, as_of }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsControlSessionParams {
    pub run_id: String,
    pub step_run_id: String,
    pub session_id: String,
    pub control: LiveSessionControlParam,
}

orrery_schema::string_enum! {
    /// Why a message or control did not reach a step's agent (#1887), with what does work instead:
    ///
    /// - `finished`: the run has ended.
    /// - `owner-unavailable`: another process drives the run; its sessions are not in this daemon.
    /// - `parked`: the run waits at a gate or a wait and no session is open. `use` names what does
    /// work: answer the gate, revise it where revision is enabled, or continue the run.
    /// - `no-live-session`: the step holds no session this daemon can steer (it is not running, or
    /// its agent offers no live controls).
    /// - `not-supported`: the step's session does not take this control.
    /// - `session-changed`: the step holds a different session from the one the caller named.
    pub enum SessionNotDeliverableReason {
        Finished = "finished",
        OwnerUnavailable = "owner-unavailable",
        Parked = "parked",
        NoLiveSession = "no-live-session",
        NotSupported = "not-supported",
        SessionChanged = "session-changed",
    }
}

orrery_schema::string_enum! {
    /// The operator tools that do work for a run that cannot take a live message.
    pub enum SessionAlternative {
        RespondToApproval = "respond_to_approval",
        ReviseInput = "revise_input",
        ContinueRun = "continue_run",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SessionNotDeliverable {
    pub reason: SessionNotDeliverableReason,
    /// Orrery's own sentence; nothing in it is the agent's text.
    pub message: String,
    pub r#use: Option<Vec<SessionAlternative>>,
}

impl Serialize for SessionNotDeliverable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("outcome", "not-deliverable")?;
        map.serialize_entry("reason", &self.reason)?;
        map.serialize_entry("message", &self.message)?;
        if let Some(value) = &self.r#use {
            map.serialize_entry("use", value)?;
        }
        map.end()
    }
}

impl SessionNotDeliverable {
    pub const OUTCOME: &'static str = "not-deliverable";
}

impl SessionNotDeliverable {
    /// The fields without a default. The others have theirs.
    pub fn new(reason: SessionNotDeliverableReason, message: String) -> Self {
        Self {
            reason,
            message,
            r#use: None,
        }
    }
}

/// Where a person's words went (#1887), as the route answered and never more than that:
/// `steered` only when the agent confirmed the running turn took them; `next-prompt` when they go
/// first in the session's next prompt; `unknown` when the agent gave no usable answer (they may have
/// reached the turn and are not sent again); `not-deliverable` when nothing was sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum SessionDelivery {
    Steered(SessionDeliverySteered),
    NextPrompt(SessionDeliveryNextPrompt),
    Unknown(SessionDeliveryUnknown),
    NotDeliverable(SessionNotDeliverable),
}

impl<'de> Deserialize<'de> for SessionDelivery {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("outcome").and_then(Value::as_str) {
            Some("steered") => types::read(value).map(Self::Steered),
            Some("next-prompt") => types::read(value).map(Self::NextPrompt),
            Some("unknown") => types::read(value).map(Self::Unknown),
            Some("not-deliverable") => types::read(value).map(Self::NotDeliverable),
            _ => Err(types::unknown_tag("SessionDelivery", "outcome", &value)),
        }
    }
}

impl SessionDelivery {
    pub fn outcome(&self) -> &'static str {
        match self {
            Self::Steered(_) => "steered",
            Self::NextPrompt(_) => "next-prompt",
            Self::Unknown(_) => "unknown",
            Self::NotDeliverable(_) => "not-deliverable",
        }
    }
}

impl From<SessionDeliverySteered> for SessionDelivery {
    fn from(value: SessionDeliverySteered) -> Self {
        Self::Steered(value)
    }
}

impl From<SessionDeliveryNextPrompt> for SessionDelivery {
    fn from(value: SessionDeliveryNextPrompt) -> Self {
        Self::NextPrompt(value)
    }
}

impl From<SessionDeliveryUnknown> for SessionDelivery {
    fn from(value: SessionDeliveryUnknown) -> Self {
        Self::Unknown(value)
    }
}

impl From<SessionNotDeliverable> for SessionDelivery {
    fn from(value: SessionNotDeliverable) -> Self {
        Self::NotDeliverable(value)
    }
}

/// `delivery` (2.86, #1887): for a `steer`, where the words went. Absent for every other control,
/// and from a daemon before 2.86.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsControlSessionResult {
    pub record: String,
    pub as_of: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery: Option<SessionDelivery>,
}

impl RunsControlSessionResult {
    /// The fields without a default. The others have theirs.
    pub fn new(record: String, as_of: String) -> Self {
        Self {
            record,
            as_of,
            delivery: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LiveSessionControlParamModel {
    pub model: String,
}

impl Serialize for LiveSessionControlParamModel {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "model")?;
        map.serialize_entry("model", &self.model)?;
        map.end()
    }
}

impl LiveSessionControlParamModel {
    pub const KIND: &'static str = "model";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LiveSessionControlParamPermissionMode {
    pub mode: LivePermissionMode,
}

impl Serialize for LiveSessionControlParamPermissionMode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "permission-mode")?;
        map.serialize_entry("mode", &self.mode)?;
        map.end()
    }
}

impl LiveSessionControlParamPermissionMode {
    pub const KIND: &'static str = "permission-mode";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveSessionControlParamStopTask {
    pub task_id: String,
}

impl Serialize for LiveSessionControlParamStopTask {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "stop-task")?;
        map.serialize_entry("taskId", &self.task_id)?;
        map.end()
    }
}

impl LiveSessionControlParamStopTask {
    pub const KIND: &'static str = "stop-task";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LiveSessionControlParamMcpReconnect {
    pub server: String,
}

impl Serialize for LiveSessionControlParamMcpReconnect {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "mcp-reconnect")?;
        map.serialize_entry("server", &self.server)?;
        map.end()
    }
}

impl LiveSessionControlParamMcpReconnect {
    pub const KIND: &'static str = "mcp-reconnect";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LiveSessionControlParamMcpEnabled {
    pub server: String,
    pub enabled: bool,
}

impl Serialize for LiveSessionControlParamMcpEnabled {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "mcp-enabled")?;
        map.serialize_entry("server", &self.server)?;
        map.serialize_entry("enabled", &self.enabled)?;
        map.end()
    }
}

impl LiveSessionControlParamMcpEnabled {
    pub const KIND: &'static str = "mcp-enabled";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LiveSessionControlParamEffort {
    pub effort: String,
}

impl Serialize for LiveSessionControlParamEffort {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "effort")?;
        map.serialize_entry("effort", &self.effort)?;
        map.end()
    }
}

impl LiveSessionControlParamEffort {
    pub const KIND: &'static str = "effort";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LiveSessionControlParamSteer {
    pub text: String,
}

impl Serialize for LiveSessionControlParamSteer {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "steer")?;
        map.serialize_entry("text", &self.text)?;
        map.end()
    }
}

impl LiveSessionControlParamSteer {
    pub const KIND: &'static str = "steer";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveSessionDiagnosticsViewModels {
    pub value: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl LiveSessionDiagnosticsViewModels {
    /// The fields without a default. The others have theirs.
    pub fn new(value: String, name: String) -> Self {
        Self {
            value,
            name,
            description: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveSessionDiagnosticsViewCommands {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub argument_hint: Option<String>,
}

impl LiveSessionDiagnosticsViewCommands {
    /// The fields without a default. The others have theirs.
    pub fn new(name: String) -> Self {
        Self {
            name,
            description: None,
            argument_hint: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveSessionDiagnosticsViewContext {
    pub total_tokens: f64,
    pub max_tokens: f64,
    pub percentage: f64,
    pub categories: Vec<LiveSessionDiagnosticsViewContextCategories>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LiveSessionDiagnosticsViewContextCategories {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    pub tokens: f64,
    pub kind: LiveSessionDiagnosticsViewContextCategoriesKind,
}

impl LiveSessionDiagnosticsViewContextCategories {
    /// The fields without a default. The others have theirs.
    pub fn new(name: String, tokens: f64, kind: LiveSessionDiagnosticsViewContextCategoriesKind) -> Self {
        Self {
            id: None,
            name,
            tokens,
            kind,
        }
    }
}

orrery_schema::string_enum! {
    pub enum LiveSessionDiagnosticsViewContextCategoriesKind {
        Used = "used",
        Free = "free",
        Buffer = "buffer",
        Deferred = "deferred",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveSessionDiagnosticsViewMcpServers {
    pub name: String,
    pub status: LiveSessionDiagnosticsViewMcpServersStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<i64>,
}

impl LiveSessionDiagnosticsViewMcpServers {
    /// The fields without a default. The others have theirs.
    pub fn new(name: String, status: LiveSessionDiagnosticsViewMcpServersStatus) -> Self {
        Self {
            name,
            status,
            tools: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum LiveSessionDiagnosticsViewMcpServersStatus {
        Connected = "connected",
        Failed = "failed",
        NeedsAuth = "needs-auth",
        Pending = "pending",
        Disabled = "disabled",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveSessionDiagnosticsViewTasks {
    pub task_id: String,
    pub r#type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl LiveSessionDiagnosticsViewTasks {
    /// The fields without a default. The others have theirs.
    pub fn new(task_id: String, r#type: String) -> Self {
        Self {
            task_id,
            r#type,
            description: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveSessionDiagnosticsViewHooks {
    pub event: String,
    pub source: String,
    pub enabled: bool,
}

orrery_schema::string_enum! {
    pub enum LiveSessionDiagnosticsViewSettingsApply {
        Now = "now",
        NextTurn = "next-turn",
    }
}

orrery_schema::string_enum! {
    pub enum LiveSessionDiagnosticsViewUnavailable {
        Commands = "commands",
        Context = "context",
        McpServers = "mcpServers",
        Models = "models",
        Hooks = "hooks",
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct SessionDeliverySteered {}

impl Serialize for SessionDeliverySteered {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("outcome", "steered")?;
        map.end()
    }
}

impl SessionDeliverySteered {
    pub const OUTCOME: &'static str = "steered";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct SessionDeliveryNextPrompt {}

impl Serialize for SessionDeliveryNextPrompt {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("outcome", "next-prompt")?;
        map.end()
    }
}

impl SessionDeliveryNextPrompt {
    pub const OUTCOME: &'static str = "next-prompt";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct SessionDeliveryUnknown {}

impl Serialize for SessionDeliveryUnknown {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("outcome", "unknown")?;
        map.end()
    }
}

impl SessionDeliveryUnknown {
    pub const OUTCOME: &'static str = "unknown";
}

/// `Id`
pub static ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 1893);
/// `Label`
pub static LABEL_SCHEMA: Schema = Schema::at(&super::GRAPH, 1894);
/// `LivePermissionModeSchema`
pub static LIVE_PERMISSION_MODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1895);
/// `LiveSessionControlSchema`
pub static LIVE_SESSION_CONTROL_SCHEMA: Schema = Schema::at(&super::GRAPH, 1912);
/// `LiveSessionControlKindSchema`
pub static LIVE_SESSION_CONTROL_KIND_SCHEMA: Schema = Schema::at(&super::GRAPH, 1913);
/// `LiveSessionDiagnosticsSchema`
pub static LIVE_SESSION_DIAGNOSTICS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1938);
/// `LiveSessionViewSchema`
pub static LIVE_SESSION_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1940);
/// `RunsLiveSessionParamsSchema`
pub static RUNS_LIVE_SESSION_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1941);
/// `RunsLiveSessionResultSchema`
pub static RUNS_LIVE_SESSION_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1943);
/// `RunsControlSessionParamsSchema`
pub static RUNS_CONTROL_SESSION_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1944);
/// `SessionNotDeliverableReasonSchema`
pub static SESSION_NOT_DELIVERABLE_REASON_SCHEMA: Schema = Schema::at(&super::GRAPH, 1945);
/// `SessionAlternativeSchema`
pub static SESSION_ALTERNATIVE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1946);
/// `SessionNotDeliverableSchema`
pub static SESSION_NOT_DELIVERABLE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1950);
/// `SessionDeliverySchema`
pub static SESSION_DELIVERY_SCHEMA: Schema = Schema::at(&super::GRAPH, 1956);
/// `RunsControlSessionResultSchema`
pub static RUNS_CONTROL_SESSION_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1958);
orrery_schema::parsed!(LiveSessionControlParam, LIVE_SESSION_CONTROL_SCHEMA);
orrery_schema::parsed!(LiveSessionDiagnosticsView, LIVE_SESSION_DIAGNOSTICS_SCHEMA);
orrery_schema::parsed!(LiveSessionView, LIVE_SESSION_VIEW_SCHEMA);
orrery_schema::parsed!(RunsLiveSessionParams, RUNS_LIVE_SESSION_PARAMS_SCHEMA);
orrery_schema::parsed!(RunsLiveSessionResult, RUNS_LIVE_SESSION_RESULT_SCHEMA);
orrery_schema::parsed!(RunsControlSessionParams, RUNS_CONTROL_SESSION_PARAMS_SCHEMA);
orrery_schema::parsed!(SessionNotDeliverable, SESSION_NOT_DELIVERABLE_SCHEMA);
orrery_schema::parsed!(SessionDelivery, SESSION_DELIVERY_SCHEMA);
orrery_schema::parsed!(RunsControlSessionResult, RUNS_CONTROL_SESSION_RESULT_SCHEMA);
