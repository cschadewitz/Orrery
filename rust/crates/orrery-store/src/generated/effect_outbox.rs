//! Generated from packages/store/src/effect-outbox.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use orrery_model::generated::hooks_http_effect::{HookHttpEffectIntent, HookHttpEffectOutcome};
use orrery_model::generated::hooks_tool_effect::{HookMcpEffectIntent, HookMcpEffectOutcome};
use orrery_model::generated::model_feedback_triggers::{FeedbackEffectIntent, FeedbackEffectOutcome};

/// The item schema of the feedback-trigger outbox, for the inbox it is built on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum FeedbackEffectRecord {
    Intent(FeedbackEffectRecordIntent),
    Outcome(FeedbackEffectRecordOutcome),
}

impl<'de> Deserialize<'de> for FeedbackEffectRecord {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("type").and_then(Value::as_str) {
            Some("intent") => types::read(value).map(Self::Intent),
            Some("outcome") => types::read(value).map(Self::Outcome),
            _ => Err(types::unknown_tag("FeedbackEffectRecord", "type", &value)),
        }
    }
}

impl FeedbackEffectRecord {
    pub fn r#type(&self) -> &'static str {
        match self {
            Self::Intent(_) => "intent",
            Self::Outcome(_) => "outcome",
        }
    }
}

impl From<FeedbackEffectRecordIntent> for FeedbackEffectRecord {
    fn from(value: FeedbackEffectRecordIntent) -> Self {
        Self::Intent(value)
    }
}

impl From<FeedbackEffectRecordOutcome> for FeedbackEffectRecord {
    fn from(value: FeedbackEffectRecordOutcome) -> Self {
        Self::Outcome(value)
    }
}

/// The item schema of the hooks' outbox, for the inbox it is built on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookHttpEffectRecord {
    Intent(HookHttpEffectRecordIntent),
    Outcome(HookHttpEffectRecordOutcome),
}

impl<'de> Deserialize<'de> for HookHttpEffectRecord {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("type").and_then(Value::as_str) {
            Some("intent") => types::read(value).map(Self::Intent),
            Some("outcome") => types::read(value).map(Self::Outcome),
            _ => Err(types::unknown_tag("HookHttpEffectRecord", "type", &value)),
        }
    }
}

impl HookHttpEffectRecord {
    pub fn r#type(&self) -> &'static str {
        match self {
            Self::Intent(_) => "intent",
            Self::Outcome(_) => "outcome",
        }
    }
}

impl From<HookHttpEffectRecordIntent> for HookHttpEffectRecord {
    fn from(value: HookHttpEffectRecordIntent) -> Self {
        Self::Intent(value)
    }
}

impl From<HookHttpEffectRecordOutcome> for HookHttpEffectRecord {
    fn from(value: HookHttpEffectRecordOutcome) -> Self {
        Self::Outcome(value)
    }
}

/// The item schema of the `mcp` hooks' outbox, one per hook journal (`hookOutboxId`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum HookMcpEffectRecord {
    Intent(HookMcpEffectRecordIntent),
    Outcome(HookMcpEffectRecordOutcome),
}

impl<'de> Deserialize<'de> for HookMcpEffectRecord {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("type").and_then(Value::as_str) {
            Some("intent") => types::read(value).map(Self::Intent),
            Some("outcome") => types::read(value).map(Self::Outcome),
            _ => Err(types::unknown_tag("HookMcpEffectRecord", "type", &value)),
        }
    }
}

impl HookMcpEffectRecord {
    pub fn r#type(&self) -> &'static str {
        match self {
            Self::Intent(_) => "intent",
            Self::Outcome(_) => "outcome",
        }
    }
}

impl From<HookMcpEffectRecordIntent> for HookMcpEffectRecord {
    fn from(value: HookMcpEffectRecordIntent) -> Self {
        Self::Intent(value)
    }
}

impl From<HookMcpEffectRecordOutcome> for HookMcpEffectRecord {
    fn from(value: HookMcpEffectRecordOutcome) -> Self {
        Self::Outcome(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct FeedbackEffectRecordIntent {
    pub intent: FeedbackEffectIntent,
}

impl Serialize for FeedbackEffectRecordIntent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "intent")?;
        map.serialize_entry("intent", &self.intent)?;
        map.end()
    }
}

impl FeedbackEffectRecordIntent {
    pub const TYPE: &'static str = "intent";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct FeedbackEffectRecordOutcome {
    pub outcome: FeedbackEffectOutcome,
}

impl Serialize for FeedbackEffectRecordOutcome {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "outcome")?;
        map.serialize_entry("outcome", &self.outcome)?;
        map.end()
    }
}

impl FeedbackEffectRecordOutcome {
    pub const TYPE: &'static str = "outcome";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct HookHttpEffectRecordIntent {
    pub intent: HookHttpEffectIntent,
}

impl Serialize for HookHttpEffectRecordIntent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "intent")?;
        map.serialize_entry("intent", &self.intent)?;
        map.end()
    }
}

impl HookHttpEffectRecordIntent {
    pub const TYPE: &'static str = "intent";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct HookHttpEffectRecordOutcome {
    pub outcome: HookHttpEffectOutcome,
}

impl Serialize for HookHttpEffectRecordOutcome {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "outcome")?;
        map.serialize_entry("outcome", &self.outcome)?;
        map.end()
    }
}

impl HookHttpEffectRecordOutcome {
    pub const TYPE: &'static str = "outcome";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct HookMcpEffectRecordIntent {
    pub intent: HookMcpEffectIntent,
}

impl Serialize for HookMcpEffectRecordIntent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "intent")?;
        map.serialize_entry("intent", &self.intent)?;
        map.end()
    }
}

impl HookMcpEffectRecordIntent {
    pub const TYPE: &'static str = "intent";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct HookMcpEffectRecordOutcome {
    pub outcome: HookMcpEffectOutcome,
}

impl Serialize for HookMcpEffectRecordOutcome {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "outcome")?;
        map.serialize_entry("outcome", &self.outcome)?;
        map.end()
    }
}

impl HookMcpEffectRecordOutcome {
    pub const TYPE: &'static str = "outcome";
}

/// `FeedbackEffectRecordSchema`
pub static FEEDBACK_EFFECT_RECORD_SCHEMA: Schema = Schema::at(&super::GRAPH, 73);
/// `HookHttpEffectRecordSchema`
pub static HOOK_HTTP_EFFECT_RECORD_SCHEMA: Schema = Schema::at(&super::GRAPH, 76);
/// `HookMcpEffectRecordSchema`
pub static HOOK_MCP_EFFECT_RECORD_SCHEMA: Schema = Schema::at(&super::GRAPH, 79);
orrery_schema::parsed!(FeedbackEffectRecord, FEEDBACK_EFFECT_RECORD_SCHEMA);
orrery_schema::parsed!(HookHttpEffectRecord, HOOK_HTTP_EFFECT_RECORD_SCHEMA);
orrery_schema::parsed!(HookMcpEffectRecord, HOOK_MCP_EFFECT_RECORD_SCHEMA);
