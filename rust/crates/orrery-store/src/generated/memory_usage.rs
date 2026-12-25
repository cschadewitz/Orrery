//! Generated from packages/store/src/memory-usage.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct UsageFile {
    pub entries: IndexMap<String, UsageFileEntries>,
    pub declined: Option<IndexMap<String, UsageFileDeclined>>,
}

impl Serialize for UsageFile {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("entries", &self.entries)?;
        if let Some(value) = &self.declined {
            map.serialize_entry("declined", value)?;
        }
        map.end()
    }
}

impl UsageFile {
    pub const VERSION: i64 = 1;
}

impl UsageFile {
    /// The fields without a default. The others have theirs.
    pub fn new(entries: IndexMap<String, UsageFileEntries>) -> Self {
        Self {
            entries,
            declined: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageFileEntries {
    pub reads: i64,
    pub last_read: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageFileDeclined {
    pub at: String,
    pub confirmations: i64,
}

/// `UsageFileSchema`
pub static USAGE_FILE_SCHEMA: Schema = Schema::at(&super::GRAPH, 56);
orrery_schema::parsed!(UsageFile, USAGE_FILE_SCHEMA);
