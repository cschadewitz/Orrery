//! Generated from packages/engine/src/plugin.ts by rust/schema-export. Do not edit.

use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRestorationIdentity {
    pub id: String,
    pub schema_version: i64,
    /// Immutable identity of the whole implementation, not merely its entry module.
    pub code_version: String,
    /// Immutable content identity of the complete dependency closure (e.g. a bundle/lock digest).
    pub dependency_identity: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRestorationRecord {
    pub spec: String,
    pub entry_digest: String,
    pub identity: PluginRestorationIdentity,
    pub data: Value,
    pub executors: Vec<String>,
}

impl Serialize for PluginRestorationRecord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("contractVersion", &1)?;
        map.serialize_entry("spec", &self.spec)?;
        map.serialize_entry("entryDigest", &self.entry_digest)?;
        map.serialize_entry("identity", &self.identity)?;
        map.serialize_entry("data", &self.data)?;
        map.serialize_entry("executors", &self.executors)?;
        map.end()
    }
}

impl PluginRestorationRecord {
    pub const CONTRACT_VERSION: i64 = 1;
}

pub type PluginRestorationRecords = Vec<PluginRestorationRecord>;
