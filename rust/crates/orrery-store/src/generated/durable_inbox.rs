//! Generated from packages/store/src/durable-inbox.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemRecord {
    pub seq: i64,
    pub at: String,
    pub key: String,
    pub digest: String,
    pub stream: Option<String>,
    pub stream_seq: i64,
    pub body: Value,
}

impl Serialize for ItemRecord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "inbox.item")?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("key", &self.key)?;
        map.serialize_entry("digest", &self.digest)?;
        if let Some(value) = &self.stream {
            map.serialize_entry("stream", value)?;
        }
        map.serialize_entry("streamSeq", &self.stream_seq)?;
        map.serialize_entry("body", &self.body)?;
        map.end()
    }
}

impl ItemRecord {
    pub const TYPE: &'static str = "inbox.item";
    pub const V: i64 = 1;
}

impl ItemRecord {
    /// The fields without a default. The others have theirs.
    pub fn new(seq: i64, at: String, key: String, digest: String, stream_seq: i64, body: Value) -> Self {
        Self {
            seq,
            at,
            key,
            digest,
            stream: None,
            stream_seq,
            body,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct InboxCursorRecord {
    pub seq: i64,
    pub at: String,
    pub consumer: String,
    pub after: i64,
}

impl Serialize for InboxCursorRecord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "inbox.cursor")?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("consumer", &self.consumer)?;
        map.serialize_entry("after", &self.after)?;
        map.end()
    }
}

impl InboxCursorRecord {
    pub const TYPE: &'static str = "inbox.cursor";
    pub const V: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct InboxFenceRecord {
    pub seq: i64,
    pub at: String,
    pub holder: String,
    pub token: i64,
}

impl Serialize for InboxFenceRecord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "inbox.fence")?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("holder", &self.holder)?;
        map.serialize_entry("token", &self.token)?;
        map.end()
    }
}

impl InboxFenceRecord {
    pub const TYPE: &'static str = "inbox.fence";
    pub const V: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Record {
    InboxItem(ItemRecord),
    InboxCursor(InboxCursorRecord),
    InboxFence(InboxFenceRecord),
}

impl<'de> Deserialize<'de> for Record {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("type").and_then(Value::as_str) {
            Some("inbox.item") => types::read(value).map(Self::InboxItem),
            Some("inbox.cursor") => types::read(value).map(Self::InboxCursor),
            Some("inbox.fence") => types::read(value).map(Self::InboxFence),
            _ => Err(types::unknown_tag("Record", "type", &value)),
        }
    }
}

impl Record {
    pub fn r#type(&self) -> &'static str {
        match self {
            Self::InboxItem(_) => "inbox.item",
            Self::InboxCursor(_) => "inbox.cursor",
            Self::InboxFence(_) => "inbox.fence",
        }
    }

    pub fn seq(&self) -> i64 {
        match self {
            Self::InboxItem(inner) => inner.seq,
            Self::InboxCursor(inner) => inner.seq,
            Self::InboxFence(inner) => inner.seq,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::InboxItem(inner) => &inner.at,
            Self::InboxCursor(inner) => &inner.at,
            Self::InboxFence(inner) => &inner.at,
        }
    }
}

impl From<ItemRecord> for Record {
    fn from(value: ItemRecord) -> Self {
        Self::InboxItem(value)
    }
}

impl From<InboxCursorRecord> for Record {
    fn from(value: InboxCursorRecord) -> Self {
        Self::InboxCursor(value)
    }
}

impl From<InboxFenceRecord> for Record {
    fn from(value: InboxFenceRecord) -> Self {
        Self::InboxFence(value)
    }
}

/// `NameSchema`
pub static NAME_SCHEMA: Schema = Schema::at(&super::GRAPH, 57);
/// `Seq`
pub static SEQ_SCHEMA: Schema = Schema::at(&super::GRAPH, 58);
/// `ItemRecordSchema`
pub static ITEM_RECORD_SCHEMA: Schema = Schema::at(&super::GRAPH, 63);
/// `CursorRecordSchema`
pub static CURSOR_RECORD_SCHEMA: Schema = Schema::at(&super::GRAPH, 65);
/// `FenceRecordSchema`
pub static FENCE_RECORD_SCHEMA: Schema = Schema::at(&super::GRAPH, 67);
/// `RecordSchema`
pub static RECORD_SCHEMA: Schema = Schema::at(&super::GRAPH, 68);
orrery_schema::parsed!(ItemRecord, ITEM_RECORD_SCHEMA);
orrery_schema::parsed!(InboxCursorRecord, CURSOR_RECORD_SCHEMA);
orrery_schema::parsed!(InboxFenceRecord, FENCE_RECORD_SCHEMA);
orrery_schema::parsed!(Record, RECORD_SCHEMA);
