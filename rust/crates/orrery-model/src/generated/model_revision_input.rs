//! Generated from packages/core/src/model/revision-input.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::model_workflow_inputs::WorkflowInputSchema;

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
        map.serialize_entry("payload", &self.payload)?;
        map.serialize_entry("composition", "replace-revision-slot")?;
        map.end()
    }
}

impl RevisionCapability {
    pub const COMPOSITION: &'static str = "replace-revision-slot";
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
    pub input_schema: WorkflowInputSchema,
    pub max_bytes: i64,
}

impl Serialize for RevisionCapabilityPayloadValues {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "values")?;
        map.serialize_entry("inputSchema", &self.input_schema)?;
        map.serialize_entry("maxBytes", &self.max_bytes)?;
        map.end()
    }
}

impl RevisionCapabilityPayloadValues {
    pub const KIND: &'static str = "values";
}

/// `RevisionCapabilitySchema`
pub static REVISION_CAPABILITY_SCHEMA: Schema = Schema::at(&super::GRAPH, 1637);
orrery_schema::parsed!(RevisionCapability, REVISION_CAPABILITY_SCHEMA);
