//! Generated from packages/protocol/src/revision-input.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use orrery_model::generated::model_workflow_inputs::WorkflowInputSchema;

pub const REVISION_METHODS: &[&str] = &["inputs.revise", "inputs.revisionPending", "inputs.replaceRevision"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum RevisionPayload {
    Text(RevisionPayloadText),
    Values(RevisionPayloadValues),
}

impl<'de> Deserialize<'de> for RevisionPayload {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("text") => types::read(value).map(Self::Text),
            Some("values") => types::read(value).map(Self::Values),
            _ => Err(types::unknown_tag("RevisionPayload", "kind", &value)),
        }
    }
}

impl RevisionPayload {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Text(_) => "text",
            Self::Values(_) => "values",
        }
    }
}

impl From<RevisionPayloadText> for RevisionPayload {
    fn from(value: RevisionPayloadText) -> Self {
        Self::Text(value)
    }
}

impl From<RevisionPayloadValues> for RevisionPayload {
    fn from(value: RevisionPayloadValues) -> Self {
        Self::Values(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionTarget {
    pub run_id: String,
    pub step_run_id: String,
    pub request_id: String,
    pub destination_id: String,
    pub expected_revision: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingRevisionTarget {
    pub run_id: String,
    pub revision_id: String,
    pub destination_id: String,
    pub attempt_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionCommand {
    pub target: RevisionTarget,
    pub payload: RevisionPayload,
    pub action_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supersedes_revision_id: Option<String>,
}

impl RevisionCommand {
    /// The fields without a default. The others have theirs.
    pub fn new(target: RevisionTarget, payload: RevisionPayload, action_id: String) -> Self {
        Self {
            target,
            payload,
            action_id,
            supersedes_revision_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplacePendingRevisionCommand {
    pub target: PendingRevisionTarget,
    pub expected_revision: String,
    pub payload: RevisionPayload,
}

orrery_schema::string_enum! {
    pub enum RevisionState {
        Pending = "pending",
        Delivered = "delivered",
        Rejected = "rejected",
        Superseded = "superseded",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionReceipt {
    pub revision_id: String,
    pub target: RevisionTarget,
    pub state: RevisionState,
    pub attempt_id: String,
    pub current_revision_id: String,
    pub expected_revision: String,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionCapability {
    pub action_id: String,
    pub destination_node_id: String,
    pub payload: RevisionCapabilityPayload,
}

impl Serialize for RevisionCapability {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("actionId", &self.action_id)?;
        map.serialize_entry("destinationNodeId", &self.destination_node_id)?;
        map.serialize_entry("composition", "replace-revision-slot")?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl RevisionCapability {
    pub const COMPOSITION: &'static str = "replace-revision-slot";
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionBoundaryView {
    pub target: RevisionTarget,
    pub capability: RevisionCapability,
    pub destination_description: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingRevisionView {
    pub target: PendingRevisionTarget,
    pub expected_revision: String,
    pub state: RevisionState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload: Option<RevisionPayload>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub boundary: Option<RevisionBoundaryView>,
    pub replacement_allowed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<PendingRevisionViewUnavailableReason>,
}

impl PendingRevisionView {
    /// The fields without a default. The others have theirs.
    pub fn new(
        target: PendingRevisionTarget,
        expected_revision: String,
        state: RevisionState,
        replacement_allowed: bool,
    ) -> Self {
        Self {
            target,
            expected_revision,
            state,
            payload: None,
            boundary: None,
            replacement_allowed,
            unavailable_reason: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Retry {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputsReviseParams {
    pub command: RevisionCommand,
    pub retry: Retry,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputsReplaceRevisionParams {
    pub command: ReplacePendingRevisionCommand,
    pub retry: Retry,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputsRevisionPendingParams {
    pub target: PendingRevisionTarget,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum RevisionResult {
    Resolved(RevisionResultResolved),
    InProgress(RevisionResultInProgress),
}

impl<'de> Deserialize<'de> for RevisionResult {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("resolved") => types::read(value).map(Self::Resolved),
            Some("in-progress") => types::read(value).map(Self::InProgress),
            _ => Err(types::unknown_tag("RevisionResult", "state", &value)),
        }
    }
}

impl RevisionResult {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Resolved(_) => "resolved",
            Self::InProgress(_) => "in-progress",
        }
    }

    pub fn operation_id(&self) -> &str {
        match self {
            Self::Resolved(inner) => &inner.operation_id,
            Self::InProgress(inner) => &inner.operation_id,
        }
    }
}

impl From<RevisionResultResolved> for RevisionResult {
    fn from(value: RevisionResultResolved) -> Self {
        Self::Resolved(value)
    }
}

impl From<RevisionResultInProgress> for RevisionResult {
    fn from(value: RevisionResultInProgress) -> Self {
        Self::InProgress(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct RevisionPayloadText {
    pub text: String,
}

impl Serialize for RevisionPayloadText {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "text")?;
        map.serialize_entry("text", &self.text)?;
        map.end()
    }
}

impl RevisionPayloadText {
    pub const KIND: &'static str = "text";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct RevisionPayloadValues {
    pub values: IndexMap<String, Value>,
}

impl Serialize for RevisionPayloadValues {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "values")?;
        map.serialize_entry("values", &self.values)?;
        map.end()
    }
}

impl RevisionPayloadValues {
    pub const KIND: &'static str = "values";
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum RevisionCapabilityPayload {
    Text(RevisionCapabilityPayloadText),
    Values(RevisionCapabilityPayloadValues),
}

impl<'de> Deserialize<'de> for RevisionCapabilityPayload {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("text") => types::read(value).map(Self::Text),
            Some("values") => types::read(value).map(Self::Values),
            _ => Err(types::unknown_tag("RevisionCapabilityPayload", "kind", &value)),
        }
    }
}

impl RevisionCapabilityPayload {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Text(_) => "text",
            Self::Values(_) => "values",
        }
    }

    pub fn max_bytes(&self) -> i64 {
        match self {
            Self::Text(inner) => inner.max_bytes,
            Self::Values(inner) => inner.max_bytes,
        }
    }
}

impl From<RevisionCapabilityPayloadText> for RevisionCapabilityPayload {
    fn from(value: RevisionCapabilityPayloadText) -> Self {
        Self::Text(value)
    }
}

impl From<RevisionCapabilityPayloadValues> for RevisionCapabilityPayload {
    fn from(value: RevisionCapabilityPayloadValues) -> Self {
        Self::Values(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionCapabilityPayloadText {
    pub max_bytes: i64,
}

impl Serialize for RevisionCapabilityPayloadText {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "text")?;
        map.serialize_entry("maxBytes", &self.max_bytes)?;
        map.end()
    }
}

impl RevisionCapabilityPayloadText {
    pub const KIND: &'static str = "text";
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionCapabilityPayloadValues {
    pub max_bytes: i64,
    pub input_schema: WorkflowInputSchema,
}

impl Serialize for RevisionCapabilityPayloadValues {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "values")?;
        map.serialize_entry("maxBytes", &self.max_bytes)?;
        map.serialize_entry("inputSchema", &self.input_schema)?;
        map.end()
    }
}

impl RevisionCapabilityPayloadValues {
    pub const KIND: &'static str = "values";
}

orrery_schema::string_enum! {
    pub enum PendingRevisionViewUnavailableReason {
        Delivered = "delivered",
        TargetChanged = "target-changed",
        Cancelled = "cancelled",
        DeliveryUncertain = "delivery-uncertain",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionResultResolved {
    pub operation_id: String,
    pub replayed: bool,
    pub result: RevisionReceipt,
}

impl Serialize for RevisionResultResolved {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "resolved")?;
        map.serialize_entry("operationId", &self.operation_id)?;
        map.serialize_entry("replayed", &self.replayed)?;
        map.serialize_entry("result", &self.result)?;
        map.end()
    }
}

impl RevisionResultResolved {
    pub const STATE: &'static str = "resolved";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionResultInProgress {
    pub operation_id: String,
}

impl Serialize for RevisionResultInProgress {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "in-progress")?;
        map.serialize_entry("operationId", &self.operation_id)?;
        map.serialize_entry("recovery", "inspect-or-retry")?;
        map.end()
    }
}

impl RevisionResultInProgress {
    pub const STATE: &'static str = "in-progress";
    pub const RECOVERY: &'static str = "inspect-or-retry";
}

/// `id`
pub static ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 238);
/// `json`
pub static JSON_SCHEMA: Schema = Schema::at(&super::GRAPH, 239);
/// `RevisionPayloadSchema`
pub static REVISION_PAYLOAD_SCHEMA: Schema = Schema::at(&super::GRAPH, 248);
/// `RevisionTargetSchema`
pub static REVISION_TARGET_SCHEMA: Schema = Schema::at(&super::GRAPH, 249);
/// `PendingRevisionTargetSchema`
pub static PENDING_REVISION_TARGET_SCHEMA: Schema = Schema::at(&super::GRAPH, 250);
/// `RevisionCommandSchema`
pub static REVISION_COMMAND_SCHEMA: Schema = Schema::at(&super::GRAPH, 252);
/// `ReplacePendingRevisionCommandSchema`
pub static REPLACE_PENDING_REVISION_COMMAND_SCHEMA: Schema = Schema::at(&super::GRAPH, 253);
/// `RevisionStateSchema`
pub static REVISION_STATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 254);
/// `RevisionReceiptSchema`
pub static REVISION_RECEIPT_SCHEMA: Schema = Schema::at(&super::GRAPH, 255);
/// `RevisionCapabilitySchema`
pub static REVISION_CAPABILITY_SCHEMA: Schema = Schema::at(&super::GRAPH, 261);
/// `RevisionBoundaryViewSchema`
pub static REVISION_BOUNDARY_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 262);
/// `PendingRevisionViewSchema`
pub static PENDING_REVISION_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 267);
/// `retry`
pub static RETRY_SCHEMA: Schema = Schema::at(&super::GRAPH, 270);
/// `InputsReviseParamsSchema`
pub static INPUTS_REVISE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 271);
/// `InputsReplaceRevisionParamsSchema`
pub static INPUTS_REPLACE_REVISION_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 272);
/// `InputsRevisionPendingParamsSchema`
pub static INPUTS_REVISION_PENDING_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 273);
/// `RevisionResultSchema`
pub static REVISION_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 276);
orrery_schema::parsed!(RevisionPayload, REVISION_PAYLOAD_SCHEMA);
orrery_schema::parsed!(RevisionTarget, REVISION_TARGET_SCHEMA);
orrery_schema::parsed!(PendingRevisionTarget, PENDING_REVISION_TARGET_SCHEMA);
orrery_schema::parsed!(RevisionCommand, REVISION_COMMAND_SCHEMA);
orrery_schema::parsed!(ReplacePendingRevisionCommand, REPLACE_PENDING_REVISION_COMMAND_SCHEMA);
orrery_schema::parsed!(RevisionReceipt, REVISION_RECEIPT_SCHEMA);
orrery_schema::parsed!(RevisionCapability, REVISION_CAPABILITY_SCHEMA);
orrery_schema::parsed!(RevisionBoundaryView, REVISION_BOUNDARY_VIEW_SCHEMA);
orrery_schema::parsed!(PendingRevisionView, PENDING_REVISION_VIEW_SCHEMA);
orrery_schema::parsed!(Retry, RETRY_SCHEMA);
orrery_schema::parsed!(InputsReviseParams, INPUTS_REVISE_PARAMS_SCHEMA);
orrery_schema::parsed!(InputsReplaceRevisionParams, INPUTS_REPLACE_REVISION_PARAMS_SCHEMA);
orrery_schema::parsed!(InputsRevisionPendingParams, INPUTS_REVISION_PENDING_PARAMS_SCHEMA);
orrery_schema::parsed!(RevisionResult, REVISION_RESULT_SCHEMA);
