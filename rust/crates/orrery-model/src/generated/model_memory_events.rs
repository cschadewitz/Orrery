//! Generated from packages/core/src/model/memory-events.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::model_memory::{MemoryEntry, MemoryLevel, MemoryOrigin, MemoryOwner, MemoryStatus, MemoryVisibility};

/// The most proposals, and the most confirmations, one consolidation writes.
pub const MEMORY_CONSOLIDATED_MAX: i64 = 50;

/// What a purge keeps of a forgotten entry's add: the fields replaying the journal checks the
/// events after it against (who owns it, how private it is, its level and status, what it
/// replaced and what it copies). Never what it said: no text, why, topic, kind, place or sources.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RedactedMemoryEntry {
    /// `mem_…`.
    pub id: String,
    pub owner: MemoryOwner,
    pub visibility: MemoryVisibility,
    pub level: MemoryLevel,
    pub status: MemoryStatus,
    /// Entries this one replaced.
    pub supersedes: Vec<String>,
    /// The entry this one is a linked copy of (a scope change copies, never moves).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_of: Option<String>,
    /// For a proposal only: the entry it would replace once accepted (#1402: consolidation's
    /// `update` and `supersede`). Proposing a replacement changes nothing; accepting it does (#1403).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaces: Option<String>,
}

impl RedactedMemoryEntry {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, owner: MemoryOwner) -> Self {
        Self {
            id,
            owner,
            visibility: MemoryVisibility::Private,
            level: MemoryLevel::L1,
            status: MemoryStatus::Proposed,
            supersedes: Vec::new(),
            copy_of: None,
            replaces: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum MemoryEventType {
        MemoryAdded = "memory.added",
        MemoryActivated = "memory.activated",
        MemoryConfirmed = "memory.confirmed",
        MemoryMarkedStale = "memory.marked-stale",
        MemorySuperseded = "memory.superseded",
        MemoryLevelMoved = "memory.level-moved",
        MemoryConsolidated = "memory.consolidated",
        MemoryHeld = "memory.held",
        MemoryForgotten = "memory.forgotten",
        MemoryRedacted = "memory.redacted",
    }
}

/// What one kind of [`MemoryEvent`] holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum MemoryEventPayload {
    MemoryAdded(MemoryEventMemoryAdded),
    MemoryActivated(MemoryEventMemoryActivated),
    MemoryConfirmed(MemoryEventMemoryConfirmed),
    MemoryMarkedStale(MemoryEventMemoryMarkedStale),
    MemorySuperseded(MemoryEventMemorySuperseded),
    MemoryLevelMoved(MemoryEventMemoryLevelMoved),
    MemoryConsolidated(MemoryEventMemoryConsolidated),
    MemoryHeld(MemoryEventMemoryHeld),
    MemoryForgotten(MemoryEventMemoryForgotten),
    MemoryRedacted(MemoryEventMemoryRedacted),
}

impl MemoryEventPayload {
    pub fn event_type(&self) -> MemoryEventType {
        match self {
            Self::MemoryAdded(_) => MemoryEventType::MemoryAdded,
            Self::MemoryActivated(_) => MemoryEventType::MemoryActivated,
            Self::MemoryConfirmed(_) => MemoryEventType::MemoryConfirmed,
            Self::MemoryMarkedStale(_) => MemoryEventType::MemoryMarkedStale,
            Self::MemorySuperseded(_) => MemoryEventType::MemorySuperseded,
            Self::MemoryLevelMoved(_) => MemoryEventType::MemoryLevelMoved,
            Self::MemoryConsolidated(_) => MemoryEventType::MemoryConsolidated,
            Self::MemoryHeld(_) => MemoryEventType::MemoryHeld,
            Self::MemoryForgotten(_) => MemoryEventType::MemoryForgotten,
            Self::MemoryRedacted(_) => MemoryEventType::MemoryRedacted,
        }
    }

    /// The payload of an event of this type.
    pub fn read(event_type: MemoryEventType, value: Value) -> Result<Self, serde_json::Error> {
        match event_type {
            MemoryEventType::MemoryAdded => types::read(value).map(Self::MemoryAdded),
            MemoryEventType::MemoryActivated => types::read(value).map(Self::MemoryActivated),
            MemoryEventType::MemoryConfirmed => types::read(value).map(Self::MemoryConfirmed),
            MemoryEventType::MemoryMarkedStale => types::read(value).map(Self::MemoryMarkedStale),
            MemoryEventType::MemorySuperseded => types::read(value).map(Self::MemorySuperseded),
            MemoryEventType::MemoryLevelMoved => types::read(value).map(Self::MemoryLevelMoved),
            MemoryEventType::MemoryConsolidated => types::read(value).map(Self::MemoryConsolidated),
            MemoryEventType::MemoryHeld => types::read(value).map(Self::MemoryHeld),
            MemoryEventType::MemoryForgotten => types::read(value).map(Self::MemoryForgotten),
            MemoryEventType::MemoryRedacted => types::read(value).map(Self::MemoryRedacted),
        }
    }
}

impl From<MemoryEventMemoryAdded> for MemoryEventPayload {
    fn from(value: MemoryEventMemoryAdded) -> Self {
        Self::MemoryAdded(value)
    }
}

impl From<MemoryEventMemoryActivated> for MemoryEventPayload {
    fn from(value: MemoryEventMemoryActivated) -> Self {
        Self::MemoryActivated(value)
    }
}

impl From<MemoryEventMemoryConfirmed> for MemoryEventPayload {
    fn from(value: MemoryEventMemoryConfirmed) -> Self {
        Self::MemoryConfirmed(value)
    }
}

impl From<MemoryEventMemoryMarkedStale> for MemoryEventPayload {
    fn from(value: MemoryEventMemoryMarkedStale) -> Self {
        Self::MemoryMarkedStale(value)
    }
}

impl From<MemoryEventMemorySuperseded> for MemoryEventPayload {
    fn from(value: MemoryEventMemorySuperseded) -> Self {
        Self::MemorySuperseded(value)
    }
}

impl From<MemoryEventMemoryLevelMoved> for MemoryEventPayload {
    fn from(value: MemoryEventMemoryLevelMoved) -> Self {
        Self::MemoryLevelMoved(value)
    }
}

impl From<MemoryEventMemoryConsolidated> for MemoryEventPayload {
    fn from(value: MemoryEventMemoryConsolidated) -> Self {
        Self::MemoryConsolidated(value)
    }
}

impl From<MemoryEventMemoryHeld> for MemoryEventPayload {
    fn from(value: MemoryEventMemoryHeld) -> Self {
        Self::MemoryHeld(value)
    }
}

impl From<MemoryEventMemoryForgotten> for MemoryEventPayload {
    fn from(value: MemoryEventMemoryForgotten) -> Self {
        Self::MemoryForgotten(value)
    }
}

impl From<MemoryEventMemoryRedacted> for MemoryEventPayload {
    fn from(value: MemoryEventMemoryRedacted) -> Self {
        Self::MemoryRedacted(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryEvent {
    /// `mev_…`.
    pub id: String,
    /// Per-journal sequence number, gap-free from 0, assigned by the journal.
    pub seq: i64,
    pub at: String,
    pub origin: MemoryOrigin,
    pub payload: MemoryEventPayload,
}

impl Serialize for MemoryEvent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("type", self.payload.event_type().as_str())?;
        map.serialize_entry("origin", &self.origin)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl<'de> Deserialize<'de> for MemoryEvent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut parts = types::Parts::new("MemoryEvent", deserializer)?;
        Ok(Self {
            id: parts.required("id")?,
            seq: parts.required("seq")?,
            at: parts.required("at")?,
            origin: parts.required("origin")?,
            payload: MemoryEventPayload::read(parts.required("type")?, parts.value("payload"))
                .map_err(serde::de::Error::custom)?,
        })
    }
}

impl MemoryEvent {
    pub fn event_type(&self) -> MemoryEventType {
        self.payload.event_type()
    }
}

/// A [`MemoryEvent`] before the store gives it `id`, `seq` and `at`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryEventInput {
    pub origin: MemoryOrigin,
    pub payload: MemoryEventPayload,
}

impl Serialize for MemoryEventInput {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", self.payload.event_type().as_str())?;
        map.serialize_entry("origin", &self.origin)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl<'de> Deserialize<'de> for MemoryEventInput {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut parts = types::Parts::new("MemoryEventInput", deserializer)?;
        Ok(Self {
            origin: parts.required("origin")?,
            payload: MemoryEventPayload::read(parts.required("type")?, parts.value("payload"))
                .map_err(serde::de::Error::custom)?,
        })
    }
}

impl MemoryEventInput {
    pub fn event_type(&self) -> MemoryEventType {
        self.payload.event_type()
    }
}

impl MemoryEventInput {
    pub fn into_event(self, id: impl Into<String>, seq: i64, at: impl Into<String>) -> MemoryEvent {
        MemoryEvent {
            id: id.into(),
            seq,
            at: at.into(),
            origin: self.origin,
            payload: self.payload,
        }
    }
}

impl MemoryEventInput {
    pub fn new(origin: impl Into<MemoryOrigin>, payload: impl Into<MemoryEventPayload>) -> Self {
        Self {
            origin: origin.into(),
            payload: payload.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEventMemoryAdded {
    pub entry: MemoryEntry,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_approved_by: Option<String>,
}

impl MemoryEventMemoryAdded {
    /// The fields without a default. The others have theirs.
    pub fn new(entry: MemoryEntry) -> Self {
        Self {
            entry,
            owner_approved_by: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEventMemoryActivated {
    pub entry_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEventMemoryConfirmed {
    pub entry_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEventMemoryMarkedStale {
    pub entry_id: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEventMemorySuperseded {
    pub entry_id: String,
    pub by: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEventMemoryLevelMoved {
    pub entry_id: String,
    pub from: MemoryLevel,
    pub to: MemoryLevel,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryEventMemoryConsolidated {
    pub key: String,
    pub entries: Vec<MemoryEntry>,
    pub confirmed: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEventMemoryHeld {
    pub entry_id: String,
    pub gate: String,
    pub failed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
}

impl MemoryEventMemoryHeld {
    /// The fields without a default. The others have theirs.
    pub fn new(entry_id: String, gate: String, failed: bool) -> Self {
        Self {
            entry_id,
            gate,
            failed,
            failure: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEventMemoryForgotten {
    pub entry_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum MemoryEventMemoryRedacted {
    MemoryAdded(MemoryEventMemoryRedactedMemoryAdded),
    MemoryConsolidated(MemoryEventMemoryRedactedMemoryConsolidated),
    MemoryMarkedStale(MemoryEventMemoryRedactedMemoryMarkedStale),
    MemoryLevelMoved(MemoryEventMemoryRedactedMemoryLevelMoved),
}

impl<'de> Deserialize<'de> for MemoryEventMemoryRedacted {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("was").and_then(Value::as_str) {
            Some("memory.added") => types::read(value).map(Self::MemoryAdded),
            Some("memory.consolidated") => types::read(value).map(Self::MemoryConsolidated),
            Some("memory.marked-stale") => types::read(value).map(Self::MemoryMarkedStale),
            Some("memory.level-moved") => types::read(value).map(Self::MemoryLevelMoved),
            _ => Err(types::unknown_tag("MemoryEventMemoryRedacted", "was", &value)),
        }
    }
}

impl MemoryEventMemoryRedacted {
    pub fn was(&self) -> &'static str {
        match self {
            Self::MemoryAdded(_) => "memory.added",
            Self::MemoryConsolidated(_) => "memory.consolidated",
            Self::MemoryMarkedStale(_) => "memory.marked-stale",
            Self::MemoryLevelMoved(_) => "memory.level-moved",
        }
    }

    pub fn purged_at(&self) -> &str {
        match self {
            Self::MemoryAdded(inner) => &inner.purged_at,
            Self::MemoryConsolidated(inner) => &inner.purged_at,
            Self::MemoryMarkedStale(inner) => &inner.purged_at,
            Self::MemoryLevelMoved(inner) => &inner.purged_at,
        }
    }
}

impl From<MemoryEventMemoryRedactedMemoryAdded> for MemoryEventMemoryRedacted {
    fn from(value: MemoryEventMemoryRedactedMemoryAdded) -> Self {
        Self::MemoryAdded(value)
    }
}

impl From<MemoryEventMemoryRedactedMemoryConsolidated> for MemoryEventMemoryRedacted {
    fn from(value: MemoryEventMemoryRedactedMemoryConsolidated) -> Self {
        Self::MemoryConsolidated(value)
    }
}

impl From<MemoryEventMemoryRedactedMemoryMarkedStale> for MemoryEventMemoryRedacted {
    fn from(value: MemoryEventMemoryRedactedMemoryMarkedStale) -> Self {
        Self::MemoryMarkedStale(value)
    }
}

impl From<MemoryEventMemoryRedactedMemoryLevelMoved> for MemoryEventMemoryRedacted {
    fn from(value: MemoryEventMemoryRedactedMemoryLevelMoved) -> Self {
        Self::MemoryLevelMoved(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEventMemoryRedactedMemoryAdded {
    pub entry: RedactedMemoryEntry,
    pub owner_approved_by: Option<String>,
    pub purged_at: String,
}

impl Serialize for MemoryEventMemoryRedactedMemoryAdded {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("was", "memory.added")?;
        map.serialize_entry("entry", &self.entry)?;
        if let Some(value) = &self.owner_approved_by {
            map.serialize_entry("ownerApprovedBy", value)?;
        }
        map.serialize_entry("purgedAt", &self.purged_at)?;
        map.end()
    }
}

impl MemoryEventMemoryRedactedMemoryAdded {
    pub const WAS: &'static str = "memory.added";
}

impl MemoryEventMemoryRedactedMemoryAdded {
    /// The fields without a default. The others have theirs.
    pub fn new(entry: RedactedMemoryEntry, purged_at: String) -> Self {
        Self {
            entry,
            owner_approved_by: None,
            purged_at,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEventMemoryRedactedMemoryConsolidated {
    pub key: String,
    /// Each forgotten entry content-free, the others whole.
    pub entries: Vec<MemoryEventMemoryRedactedMemoryConsolidatedEntries>,
    pub confirmed: Vec<String>,
    pub purged_at: String,
}

impl Serialize for MemoryEventMemoryRedactedMemoryConsolidated {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("was", "memory.consolidated")?;
        map.serialize_entry("key", &self.key)?;
        map.serialize_entry("entries", &self.entries)?;
        map.serialize_entry("confirmed", &self.confirmed)?;
        map.serialize_entry("purgedAt", &self.purged_at)?;
        map.end()
    }
}

impl MemoryEventMemoryRedactedMemoryConsolidated {
    pub const WAS: &'static str = "memory.consolidated";
}

/// Each forgotten entry content-free, the others whole.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum MemoryEventMemoryRedactedMemoryConsolidatedEntries {
    MemoryEntry(MemoryEntry),
    RedactedMemoryEntry(RedactedMemoryEntry),
}

impl<'de> Deserialize<'de> for MemoryEventMemoryRedactedMemoryConsolidatedEntries {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if types::only(
            &value,
            &[
                "id",
                "kind",
                "owner",
                "place",
                "text",
                "why",
                "topic",
                "sources",
                "trust",
                "level",
                "status",
                "visibility",
                "validFrom",
                "lastConfirmed",
                "supersedes",
                "replaces",
                "supersededBy",
                "copyOf",
                "copies",
                "origin",
                "createdAt",
                "updatedAt",
            ],
        ) && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::MemoryEntry(inner));
        }
        if types::only(
            &value,
            &[
                "id",
                "owner",
                "visibility",
                "level",
                "status",
                "supersedes",
                "copyOf",
                "replaces",
            ],
        ) && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::RedactedMemoryEntry(inner));
        }
        Err(types::no_variant("MemoryEventMemoryRedactedMemoryConsolidatedEntries"))
    }
}

impl From<MemoryEntry> for MemoryEventMemoryRedactedMemoryConsolidatedEntries {
    fn from(value: MemoryEntry) -> Self {
        Self::MemoryEntry(value)
    }
}

impl From<RedactedMemoryEntry> for MemoryEventMemoryRedactedMemoryConsolidatedEntries {
    fn from(value: RedactedMemoryEntry) -> Self {
        Self::RedactedMemoryEntry(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEventMemoryRedactedMemoryMarkedStale {
    pub entry_id: String,
    pub purged_at: String,
}

impl Serialize for MemoryEventMemoryRedactedMemoryMarkedStale {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("was", "memory.marked-stale")?;
        map.serialize_entry("entryId", &self.entry_id)?;
        map.serialize_entry("purgedAt", &self.purged_at)?;
        map.end()
    }
}

impl MemoryEventMemoryRedactedMemoryMarkedStale {
    pub const WAS: &'static str = "memory.marked-stale";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEventMemoryRedactedMemoryLevelMoved {
    pub entry_id: String,
    pub from: MemoryLevel,
    pub to: MemoryLevel,
    pub purged_at: String,
}

impl Serialize for MemoryEventMemoryRedactedMemoryLevelMoved {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("was", "memory.level-moved")?;
        map.serialize_entry("entryId", &self.entry_id)?;
        map.serialize_entry("from", &self.from)?;
        map.serialize_entry("to", &self.to)?;
        map.serialize_entry("purgedAt", &self.purged_at)?;
        map.end()
    }
}

impl MemoryEventMemoryRedactedMemoryLevelMoved {
    pub const WAS: &'static str = "memory.level-moved";
}

/// `RedactedMemoryEntrySchema`
pub static REDACTED_MEMORY_ENTRY_SCHEMA: Schema = Schema::at(&super::GRAPH, 2119);
/// `MemoryEventSchema`
pub static MEMORY_EVENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2157);
orrery_schema::parsed!(RedactedMemoryEntry, REDACTED_MEMORY_ENTRY_SCHEMA);
orrery_schema::parsed!(MemoryEvent, MEMORY_EVENT_SCHEMA);
