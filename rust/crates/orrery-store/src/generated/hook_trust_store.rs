//! Generated from packages/store/src/hook-trust-store.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

/// One trusted hook. Paths are absolute real paths on the daemon's host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookTrustRecord {
    pub r#ref: String,
    pub trust_hash: String,
    /// The program's digest; absent for a hook with no program (`http`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub program_digest: Option<String>,
    /// The original program's real path when trusted; the definition must still point there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub program_path: Option<String>,
    /// The interpreter's or shell's absolute path, which runs the pinned copy.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interpreter_path: Option<String>,
    pub trusted_at: String,
    /// The principal that trusted it.
    pub by: String,
}

impl HookTrustRecord {
    /// The fields without a default. The others have theirs.
    pub fn new(r#ref: String, trust_hash: String, trusted_at: String, by: String) -> Self {
        Self {
            r#ref,
            trust_hash,
            program_digest: None,
            program_path: None,
            interpreter_path: None,
            trusted_at,
            by,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Checkpoint {
    pub seq: i64,
    pub records: Vec<HookTrustRecord>,
}

impl Serialize for Checkpoint {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("records", &self.records)?;
        map.end()
    }
}

impl Checkpoint {
    pub const VERSION: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum JournalEntry {
    Trust(JournalEntryTrust),
    Revoke(JournalEntryRevoke),
}

impl<'de> Deserialize<'de> for JournalEntry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("op").and_then(Value::as_str) {
            Some("trust") => types::read(value).map(Self::Trust),
            Some("revoke") => types::read(value).map(Self::Revoke),
            _ => Err(types::unknown_tag("JournalEntry", "op", &value)),
        }
    }
}

impl JournalEntry {
    pub fn op(&self) -> &'static str {
        match self {
            Self::Trust(_) => "trust",
            Self::Revoke(_) => "revoke",
        }
    }

    pub fn seq(&self) -> i64 {
        match self {
            Self::Trust(inner) => inner.seq,
            Self::Revoke(inner) => inner.seq,
        }
    }
}

impl From<JournalEntryTrust> for JournalEntry {
    fn from(value: JournalEntryTrust) -> Self {
        Self::Trust(value)
    }
}

impl From<JournalEntryRevoke> for JournalEntry {
    fn from(value: JournalEntryRevoke) -> Self {
        Self::Revoke(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct JournalEntryTrust {
    pub seq: i64,
    pub record: HookTrustRecord,
}

impl Serialize for JournalEntryTrust {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("op", "trust")?;
        map.serialize_entry("record", &self.record)?;
        map.end()
    }
}

impl JournalEntryTrust {
    pub const OP: &'static str = "trust";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct JournalEntryRevoke {
    pub seq: i64,
    pub r#ref: String,
    pub at: String,
    pub by: String,
}

impl Serialize for JournalEntryRevoke {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("op", "revoke")?;
        map.serialize_entry("ref", &self.r#ref)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("by", &self.by)?;
        map.end()
    }
}

impl JournalEntryRevoke {
    pub const OP: &'static str = "revoke";
}

/// `Digest`
pub static DIGEST_SCHEMA: Schema = Schema::at(&super::GRAPH, 128);
/// `HookTrustRecordSchema`
pub static HOOK_TRUST_RECORD_SCHEMA: Schema = Schema::at(&super::GRAPH, 131);
/// `CheckpointSchema`
pub static CHECKPOINT_SCHEMA: Schema = Schema::at(&super::GRAPH, 133);
/// `JournalEntrySchema`
pub static JOURNAL_ENTRY_SCHEMA: Schema = Schema::at(&super::GRAPH, 138);
orrery_schema::parsed!(HookTrustRecord, HOOK_TRUST_RECORD_SCHEMA);
orrery_schema::parsed!(Checkpoint, CHECKPOINT_SCHEMA);
orrery_schema::parsed!(JournalEntry, JOURNAL_ENTRY_SCHEMA);
