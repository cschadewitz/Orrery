//! Generated from packages/core/src/hooks/match.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::SchemaTable;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde_json::Value;

use super::hooks_payloads::{
    HookInputKind, HookMemoryKind, HookMemoryOwner, HookMemoryPlace, HookPermissionBasis, HookRemoteState,
    HookRunOrigin, HookStepEnd, HookToolEnd,
};
use super::model_run::RunOutcome;

/// A pattern field: one pattern or a list of them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookMatchValue {
    String(String),
    List(Vec<String>),
}

impl<'de> Deserialize<'de> for HookMatchValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string() {
            return types::read(value).map(Self::String);
        }
        if value.is_array()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::List(inner));
        }
        Err(types::no_variant("HookMatchValue"))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookMatchRunAdmit {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<HookMatchRunAdmitOrigin>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookMatchStepPre {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_type: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<HookMatchValue>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookMatchPromptPre {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_type: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub follow_up: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookMatchToolPre {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookMatchToolPreDecision>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookMatchPermissionRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<HookMatchValue>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookMatchStepCompleting {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact_kind: Option<HookMatchValue>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookMatchMemoryAdmitting {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<HookMatchMemoryAdmittingKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<HookMatchMemoryAdmittingOwner>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<HookMatchMemoryAdmittingPlace>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookMatchRunStarted {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow: Option<HookMatchValue>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookMatchRunFinished {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<HookMatchRunFinishedOutcome>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookMatchStepStarted {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<HookMatchValue>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookMatchStepFinished {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<HookMatchStepFinishedStatus>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookMatchNodeTransition {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<HookMatchValue>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookMatchAgentSessionOpened {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<HookMatchValue>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookMatchToolPost {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<HookMatchToolPostStatus>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookMatchPermissionDecided {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub basis: Option<HookMatchPermissionDecidedBasis>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookMatchInputOpened {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<HookMatchInputOpenedKind>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookMatchInputAnswered {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<HookMatchInputAnsweredKind>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookMatchArtifactRecorded {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<HookMatchValue>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookMatchPlanChanged {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change: Option<HookMatchValue>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookMatchMemoryChanged {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change: Option<HookMatchValue>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookMatchRemoteChanged {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote: Option<HookMatchValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<HookMatchRemoteChangedState>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookMatchConfigApplied {}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookMatchDaemonStarted {}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookMatchDaemonStopping {}

/// One pattern: an exact string with `*` as its only wildcard.
pub type HookMatchPattern = String;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookMatchRunAdmitOrigin {
    HookRunOrigin(HookRunOrigin),
    List(Vec<HookRunOrigin>),
}

impl<'de> Deserialize<'de> for HookMatchRunAdmitOrigin {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::HookRunOrigin(inner));
        }
        if value.is_array()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::List(inner));
        }
        Err(types::no_variant("HookMatchRunAdmitOrigin"))
    }
}

impl From<HookRunOrigin> for HookMatchRunAdmitOrigin {
    fn from(value: HookRunOrigin) -> Self {
        Self::HookRunOrigin(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookMatchToolPreDecision {
    Known(HookMatchToolPreDecisionKnown),
    List(Vec<HookMatchToolPreDecisionKnown>),
}

impl<'de> Deserialize<'de> for HookMatchToolPreDecision {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Known(inner));
        }
        if value.is_array()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::List(inner));
        }
        Err(types::no_variant("HookMatchToolPreDecision"))
    }
}

impl From<HookMatchToolPreDecisionKnown> for HookMatchToolPreDecision {
    fn from(value: HookMatchToolPreDecisionKnown) -> Self {
        Self::Known(value)
    }
}

orrery_schema::string_enum! {
    pub enum HookMatchToolPreDecisionKnown {
        Allow = "allow",
        Ask = "ask",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookMatchMemoryAdmittingKind {
    HookMemoryKind(HookMemoryKind),
    List(Vec<HookMemoryKind>),
}

impl<'de> Deserialize<'de> for HookMatchMemoryAdmittingKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::HookMemoryKind(inner));
        }
        if value.is_array()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::List(inner));
        }
        Err(types::no_variant("HookMatchMemoryAdmittingKind"))
    }
}

impl From<HookMemoryKind> for HookMatchMemoryAdmittingKind {
    fn from(value: HookMemoryKind) -> Self {
        Self::HookMemoryKind(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookMatchMemoryAdmittingOwner {
    HookMemoryOwner(HookMemoryOwner),
    List(Vec<HookMemoryOwner>),
}

impl<'de> Deserialize<'de> for HookMatchMemoryAdmittingOwner {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::HookMemoryOwner(inner));
        }
        if value.is_array()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::List(inner));
        }
        Err(types::no_variant("HookMatchMemoryAdmittingOwner"))
    }
}

impl From<HookMemoryOwner> for HookMatchMemoryAdmittingOwner {
    fn from(value: HookMemoryOwner) -> Self {
        Self::HookMemoryOwner(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookMatchMemoryAdmittingPlace {
    HookMemoryPlace(HookMemoryPlace),
    List(Vec<HookMemoryPlace>),
}

impl<'de> Deserialize<'de> for HookMatchMemoryAdmittingPlace {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::HookMemoryPlace(inner));
        }
        if value.is_array()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::List(inner));
        }
        Err(types::no_variant("HookMatchMemoryAdmittingPlace"))
    }
}

impl From<HookMemoryPlace> for HookMatchMemoryAdmittingPlace {
    fn from(value: HookMemoryPlace) -> Self {
        Self::HookMemoryPlace(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookMatchRunFinishedOutcome {
    RunOutcome(RunOutcome),
    List(Vec<RunOutcome>),
}

impl<'de> Deserialize<'de> for HookMatchRunFinishedOutcome {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::RunOutcome(inner));
        }
        if value.is_array()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::List(inner));
        }
        Err(types::no_variant("HookMatchRunFinishedOutcome"))
    }
}

impl From<RunOutcome> for HookMatchRunFinishedOutcome {
    fn from(value: RunOutcome) -> Self {
        Self::RunOutcome(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookMatchStepFinishedStatus {
    HookStepEnd(HookStepEnd),
    List(Vec<HookStepEnd>),
}

impl<'de> Deserialize<'de> for HookMatchStepFinishedStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::HookStepEnd(inner));
        }
        if value.is_array()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::List(inner));
        }
        Err(types::no_variant("HookMatchStepFinishedStatus"))
    }
}

impl From<HookStepEnd> for HookMatchStepFinishedStatus {
    fn from(value: HookStepEnd) -> Self {
        Self::HookStepEnd(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookMatchToolPostStatus {
    HookToolEnd(HookToolEnd),
    List(Vec<HookToolEnd>),
}

impl<'de> Deserialize<'de> for HookMatchToolPostStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::HookToolEnd(inner));
        }
        if value.is_array()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::List(inner));
        }
        Err(types::no_variant("HookMatchToolPostStatus"))
    }
}

impl From<HookToolEnd> for HookMatchToolPostStatus {
    fn from(value: HookToolEnd) -> Self {
        Self::HookToolEnd(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookMatchPermissionDecidedBasis {
    HookPermissionBasis(HookPermissionBasis),
    List(Vec<HookPermissionBasis>),
}

impl<'de> Deserialize<'de> for HookMatchPermissionDecidedBasis {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::HookPermissionBasis(inner));
        }
        if value.is_array()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::List(inner));
        }
        Err(types::no_variant("HookMatchPermissionDecidedBasis"))
    }
}

impl From<HookPermissionBasis> for HookMatchPermissionDecidedBasis {
    fn from(value: HookPermissionBasis) -> Self {
        Self::HookPermissionBasis(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookMatchInputOpenedKind {
    HookInputKind(HookInputKind),
    List(Vec<HookInputKind>),
}

impl<'de> Deserialize<'de> for HookMatchInputOpenedKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::HookInputKind(inner));
        }
        if value.is_array()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::List(inner));
        }
        Err(types::no_variant("HookMatchInputOpenedKind"))
    }
}

impl From<HookInputKind> for HookMatchInputOpenedKind {
    fn from(value: HookInputKind) -> Self {
        Self::HookInputKind(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookMatchInputAnsweredKind {
    HookInputKind(HookInputKind),
    List(Vec<HookInputKind>),
}

impl<'de> Deserialize<'de> for HookMatchInputAnsweredKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::HookInputKind(inner));
        }
        if value.is_array()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::List(inner));
        }
        Err(types::no_variant("HookMatchInputAnsweredKind"))
    }
}

impl From<HookInputKind> for HookMatchInputAnsweredKind {
    fn from(value: HookInputKind) -> Self {
        Self::HookInputKind(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookMatchRemoteChangedState {
    HookRemoteState(HookRemoteState),
    List(Vec<HookRemoteState>),
}

impl<'de> Deserialize<'de> for HookMatchRemoteChangedState {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::HookRemoteState(inner));
        }
        if value.is_array()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::List(inner));
        }
        Err(types::no_variant("HookMatchRemoteChangedState"))
    }
}

impl From<HookRemoteState> for HookMatchRemoteChangedState {
    fn from(value: HookRemoteState) -> Self {
        Self::HookRemoteState(value)
    }
}

/// `HookMatchPatternSchema`
pub static HOOK_MATCH_PATTERN_SCHEMA: Schema = Schema::at(&super::GRAPH, 1140);
/// `HookMatchValueSchema`
pub static HOOK_MATCH_VALUE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1142);
/// `pattern`
pub static PATTERN_SCHEMA: Schema = Schema::at(&super::GRAPH, 1143);
/// `HOOK_MATCH_SCHEMAS`
pub static HOOK_MATCH_SCHEMAS: SchemaTable = SchemaTable::new(&[
    ("run.admit", &super::GRAPH, 1147),
    ("step.pre", &super::GRAPH, 1148),
    ("prompt.pre", &super::GRAPH, 1149),
    ("tool.pre", &super::GRAPH, 1153),
    ("permission.request", &super::GRAPH, 1154),
    ("step.completing", &super::GRAPH, 1155),
    ("memory.admitting", &super::GRAPH, 1165),
    ("run.started", &super::GRAPH, 1166),
    ("run.paused", &super::GRAPH, 1167),
    ("run.resumed", &super::GRAPH, 1168),
    ("run.finished", &super::GRAPH, 1172),
    ("step.started", &super::GRAPH, 1173),
    ("step.waiting", &super::GRAPH, 1174),
    ("step.finished", &super::GRAPH, 1178),
    ("node.transition", &super::GRAPH, 1179),
    ("agent.session.opened", &super::GRAPH, 1180),
    ("agent.session.closed", &super::GRAPH, 1181),
    ("tool.post", &super::GRAPH, 1185),
    ("permission.decided", &super::GRAPH, 1189),
    ("input.opened", &super::GRAPH, 1193),
    ("input.answered", &super::GRAPH, 1194),
    ("artifact.recorded", &super::GRAPH, 1195),
    ("plan.changed", &super::GRAPH, 1196),
    ("memory.changed", &super::GRAPH, 1197),
    ("remote.changed", &super::GRAPH, 1201),
    ("config.applied", &super::GRAPH, 1202),
    ("daemon.started", &super::GRAPH, 1203),
    ("daemon.stopping", &super::GRAPH, 1204),
]);
orrery_schema::parsed!(HookMatchValue, HOOK_MATCH_VALUE_SCHEMA);
