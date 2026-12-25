//! Generated from packages/protocol/src/operator-sessions.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::live_sessions::{LiveSessionControlKind, LiveSessionView, SessionDelivery, SessionNotDeliverable};
use super::operator_reads::OperatorTarget;

pub const OPERATOR_LIVE_SESSION_METHOD: &str = "operator.liveSession";

pub const OPERATOR_CONTROL_SESSION_METHOD: &str = "operator.controlSession";

/// The control kinds the operator path takes; every other kind is refused there.
pub const OPERATOR_SESSION_CONTROL_KINDS: &[&str] = &["steer", "model", "effort", "stop-task"];

/// The two methods, in the order `hello.methods` and discovery list them.
pub const OPERATOR_SESSION_METHODS: &[&str] = &["operator.liveSession", "operator.controlSession"];

/// The settings an operator may change on a live session: `model`, `effort` and `stop-task`. Not
/// `permission-mode` or `mcp-reconnect`/`mcp-enabled`, which only a person sets, in the app.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum OperatorSessionSetting {
    Model(OperatorSessionSettingModel),
    Effort(OperatorSessionSettingEffort),
    StopTask(OperatorSessionSettingStopTask),
}

impl<'de> Deserialize<'de> for OperatorSessionSetting {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("model") => types::read(value).map(Self::Model),
            Some("effort") => types::read(value).map(Self::Effort),
            Some("stop-task") => types::read(value).map(Self::StopTask),
            _ => Err(types::unknown_tag("OperatorSessionSetting", "kind", &value)),
        }
    }
}

impl OperatorSessionSetting {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Model(_) => "model",
            Self::Effort(_) => "effort",
            Self::StopTask(_) => "stop-task",
        }
    }
}

impl From<OperatorSessionSettingModel> for OperatorSessionSetting {
    fn from(value: OperatorSessionSettingModel) -> Self {
        Self::Model(value)
    }
}

impl From<OperatorSessionSettingEffort> for OperatorSessionSetting {
    fn from(value: OperatorSessionSettingEffort) -> Self {
        Self::Effort(value)
    }
}

impl From<OperatorSessionSettingStopTask> for OperatorSessionSetting {
    fn from(value: OperatorSessionSettingStopTask) -> Self {
        Self::StopTask(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorLiveSessionParams {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    pub run_id: String,
    pub step_run_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorLiveSessionResult {
    pub run_id: String,
    pub step_run_id: String,
    pub session: Option<LiveSessionView>,
    /// With `session: null`: why this daemon holds none for the step, and what does work instead.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub absent: Option<SessionNotDeliverable>,
    pub as_of: String,
}

impl OperatorLiveSessionResult {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String, step_run_id: String, as_of: String) -> Self {
        Self {
            run_id,
            step_run_id,
            session: None,
            absent: None,
            as_of,
        }
    }
}

/// Exactly one of `text` (a message, sent as a `steer`) or `control` (a setting). `sessionId`, when
/// given, pins the session: a step that holds another one answers `session-changed`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorControlSessionParams {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    pub run_id: String,
    pub step_run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub control: Option<OperatorSessionSetting>,
}

impl OperatorControlSessionParams {
    /// The fields without a default. The others have theirs.
    pub fn new(target: OperatorTarget, run_id: String, step_run_id: String) -> Self {
        Self {
            target,
            run_id,
            step_run_id,
            session_id: None,
            text: None,
            control: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorControlSessionResult {
    pub run_id: String,
    pub step_run_id: String,
    pub control: LiveSessionControlKind,
    /// Whether the control reached the session. `false` only with a `not-deliverable` delivery.
    pub applied: bool,
    /// The session it was applied to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Orrery's own line for what changed, as the run's log records it; never the message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record: Option<String>,
    /// For a message: where it went. For a setting: only when it was not deliverable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery: Option<SessionDelivery>,
    pub as_of: String,
}

impl OperatorControlSessionResult {
    /// The fields without a default. The others have theirs.
    pub fn new(
        run_id: String,
        step_run_id: String,
        control: LiveSessionControlKind,
        applied: bool,
        as_of: String,
    ) -> Self {
        Self {
            run_id,
            step_run_id,
            control,
            applied,
            session_id: None,
            record: None,
            delivery: None,
            as_of,
        }
    }
}

/// A person's words for a running agent: at most `LIVE_STEER_MAX_BYTES` (16 KiB) of UTF-8.
pub type OperatorSessionText = String;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct OperatorSessionSettingModel {
    pub model: String,
}

impl Serialize for OperatorSessionSettingModel {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "model")?;
        map.serialize_entry("model", &self.model)?;
        map.end()
    }
}

impl OperatorSessionSettingModel {
    pub const KIND: &'static str = "model";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct OperatorSessionSettingEffort {
    pub effort: String,
}

impl Serialize for OperatorSessionSettingEffort {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "effort")?;
        map.serialize_entry("effort", &self.effort)?;
        map.end()
    }
}

impl OperatorSessionSettingEffort {
    pub const KIND: &'static str = "effort";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorSessionSettingStopTask {
    pub task_id: String,
}

impl Serialize for OperatorSessionSettingStopTask {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "stop-task")?;
        map.serialize_entry("taskId", &self.task_id)?;
        map.end()
    }
}

impl OperatorSessionSettingStopTask {
    pub const KIND: &'static str = "stop-task";
}

/// `Id`
pub static ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 2368);
/// `OperatorSessionTextSchema`
pub static OPERATOR_SESSION_TEXT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2369);
/// `OperatorSessionSettingSchema`
pub static OPERATOR_SESSION_SETTING_SCHEMA: Schema = Schema::at(&super::GRAPH, 2370);
/// `OperatorLiveSessionParamsSchema`
pub static OPERATOR_LIVE_SESSION_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2371);
/// `OperatorLiveSessionResultSchema`
pub static OPERATOR_LIVE_SESSION_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2373);
/// `OperatorControlSessionParamsSchema`
pub static OPERATOR_CONTROL_SESSION_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2377);
/// `OperatorControlSessionResultSchema`
pub static OPERATOR_CONTROL_SESSION_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2379);
orrery_schema::parsed!(OperatorSessionSetting, OPERATOR_SESSION_SETTING_SCHEMA);
orrery_schema::parsed!(OperatorLiveSessionParams, OPERATOR_LIVE_SESSION_PARAMS_SCHEMA);
orrery_schema::parsed!(OperatorLiveSessionResult, OPERATOR_LIVE_SESSION_RESULT_SCHEMA);
orrery_schema::parsed!(OperatorControlSessionParams, OPERATOR_CONTROL_SESSION_PARAMS_SCHEMA);
orrery_schema::parsed!(OperatorControlSessionResult, OPERATOR_CONTROL_SESSION_RESULT_SCHEMA);
