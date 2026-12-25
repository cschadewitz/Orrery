//! Generated from packages/protocol/src/maintenance.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

/// Additive owner-only proof method; legacy maintenance never implies runtime idle.
pub const MAINTENANCE_RUNTIME_METHOD: &str = "maintenance.runtime";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaintenanceParams {
    pub action: MaintenanceParamsAction,
    pub token: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaintenanceResult {
    pub ready: bool,
    pub active: Vec<String>,
}

orrery_schema::string_enum! {
    pub enum RuntimeActivityReason {
        Rpc = "rpc",
        Execution = "execution",
        Callback = "callback",
        Renewal = "renewal",
        Dispatch = "dispatch",
        Continuation = "continuation",
        Recovery = "recovery",
        Unavailable = "unavailable",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeMaintenanceTarget {
    pub workspace_id: String,
    pub instance_id: String,
    pub process_id: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeMaintenanceParams {
    pub action: MaintenanceParamsAction,
    pub token: String,
    pub target: RuntimeMaintenanceTarget,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct RuntimeMaintenanceResult {
    pub target: RuntimeMaintenanceTarget,
    pub outcome: RuntimeMaintenanceResultOutcome,
    pub active: Vec<RuntimeActivityReason>,
}

impl Serialize for RuntimeMaintenanceResult {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("proof", "runtime-v1")?;
        map.serialize_entry("target", &self.target)?;
        map.serialize_entry("outcome", &self.outcome)?;
        map.serialize_entry("active", &self.active)?;
        map.end()
    }
}

impl RuntimeMaintenanceResult {
    pub const PROOF: &'static str = "runtime-v1";
}

/// Drain is distinct from idle proof: existing work may still need answers or continuation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeDrainParams {
    pub action: RuntimeDrainParamsAction,
    pub token: String,
    pub target: RuntimeMaintenanceTarget,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum RuntimeMaintenanceRequest {
    RuntimeMaintenanceParams(RuntimeMaintenanceParams),
    RuntimeDrainParams(RuntimeDrainParams),
}

impl<'de> Deserialize<'de> for RuntimeMaintenanceRequest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("action").and_then(Value::as_str) {
            Some("prepare") | Some("resume") => types::read(value).map(Self::RuntimeMaintenanceParams),
            Some("drain") | Some("defer") => types::read(value).map(Self::RuntimeDrainParams),
            _ => Err(types::unknown_tag("RuntimeMaintenanceRequest", "action", &value)),
        }
    }
}

impl RuntimeMaintenanceRequest {
    pub fn action(&self) -> &'static str {
        match self {
            Self::RuntimeMaintenanceParams(inner) => inner.action.as_str(),
            Self::RuntimeDrainParams(inner) => inner.action.as_str(),
        }
    }

    pub fn token(&self) -> &str {
        match self {
            Self::RuntimeMaintenanceParams(inner) => &inner.token,
            Self::RuntimeDrainParams(inner) => &inner.token,
        }
    }

    pub fn target(&self) -> &RuntimeMaintenanceTarget {
        match self {
            Self::RuntimeMaintenanceParams(inner) => &inner.target,
            Self::RuntimeDrainParams(inner) => &inner.target,
        }
    }
}

impl From<RuntimeMaintenanceParams> for RuntimeMaintenanceRequest {
    fn from(value: RuntimeMaintenanceParams) -> Self {
        Self::RuntimeMaintenanceParams(value)
    }
}

impl From<RuntimeDrainParams> for RuntimeMaintenanceRequest {
    fn from(value: RuntimeDrainParams) -> Self {
        Self::RuntimeDrainParams(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct RuntimeDrainResult {
    pub target: RuntimeMaintenanceTarget,
    pub outcome: RuntimeDrainResultOutcome,
    pub active: Vec<RuntimeActivityReason>,
    pub unfinished: Vec<RuntimeDrainResultUnfinished>,
    pub truncated: bool,
}

impl Serialize for RuntimeDrainResult {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("proof", "runtime-drain-v1")?;
        map.serialize_entry("target", &self.target)?;
        map.serialize_entry("outcome", &self.outcome)?;
        map.serialize_entry("active", &self.active)?;
        map.serialize_entry("unfinished", &self.unfinished)?;
        map.serialize_entry("truncated", &self.truncated)?;
        map.end()
    }
}

impl RuntimeDrainResult {
    pub const PROOF: &'static str = "runtime-drain-v1";
}

orrery_schema::string_enum! {
    pub enum MaintenanceParamsAction {
        Prepare = "prepare",
        Resume = "resume",
    }
}

orrery_schema::string_enum! {
    pub enum RuntimeMaintenanceResultOutcome {
        Held = "held",
        Blocked = "blocked",
        Released = "released",
    }
}

orrery_schema::string_enum! {
    pub enum RuntimeDrainParamsAction {
        Drain = "drain",
        Defer = "defer",
    }
}

orrery_schema::string_enum! {
    pub enum RuntimeDrainResultOutcome {
        Draining = "draining",
        Held = "held",
        Blocked = "blocked",
        Released = "released",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeDrainResultUnfinished {
    pub status: RuntimeDrainResultUnfinishedStatus,
    pub count: i64,
}

orrery_schema::string_enum! {
    pub enum RuntimeDrainResultUnfinishedStatus {
        Created = "created",
        Running = "running",
        Waiting = "waiting",
        Paused = "paused",
    }
}

/// `MaintenanceParamsSchema`
pub static MAINTENANCE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2182);
/// `MaintenanceResultSchema`
pub static MAINTENANCE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2183);
/// `RuntimeActivityReasonSchema`
pub static RUNTIME_ACTIVITY_REASON_SCHEMA: Schema = Schema::at(&super::GRAPH, 2184);
/// `RuntimeMaintenanceTargetSchema`
pub static RUNTIME_MAINTENANCE_TARGET_SCHEMA: Schema = Schema::at(&super::GRAPH, 2185);
/// `RuntimeMaintenanceParamsSchema`
pub static RUNTIME_MAINTENANCE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2186);
/// `RuntimeMaintenanceResultSchema`
pub static RUNTIME_MAINTENANCE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2190);
/// `RuntimeDrainParamsSchema`
pub static RUNTIME_DRAIN_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2192);
/// `RuntimeMaintenanceRequestSchema`
pub static RUNTIME_MAINTENANCE_REQUEST_SCHEMA: Schema = Schema::at(&super::GRAPH, 2193);
/// `RuntimeDrainResultSchema`
pub static RUNTIME_DRAIN_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2200);
orrery_schema::parsed!(MaintenanceParams, MAINTENANCE_PARAMS_SCHEMA);
orrery_schema::parsed!(MaintenanceResult, MAINTENANCE_RESULT_SCHEMA);
orrery_schema::parsed!(RuntimeMaintenanceTarget, RUNTIME_MAINTENANCE_TARGET_SCHEMA);
orrery_schema::parsed!(RuntimeMaintenanceParams, RUNTIME_MAINTENANCE_PARAMS_SCHEMA);
orrery_schema::parsed!(RuntimeMaintenanceResult, RUNTIME_MAINTENANCE_RESULT_SCHEMA);
orrery_schema::parsed!(RuntimeDrainParams, RUNTIME_DRAIN_PARAMS_SCHEMA);
orrery_schema::parsed!(RuntimeMaintenanceRequest, RUNTIME_MAINTENANCE_REQUEST_SCHEMA);
orrery_schema::parsed!(RuntimeDrainResult, RUNTIME_DRAIN_RESULT_SCHEMA);
