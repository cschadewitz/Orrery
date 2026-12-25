//! Generated from packages/store/src/store-format.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreFormatMarker {
    pub epoch: String,
    pub written_by: String,
    pub updated_at: String,
    pub backup: Option<String>,
    /// On a store switched to SQLite: the id its database holds in `store_binding` (#339).
    pub sqlite_id: Option<String>,
    /// On a store converted from a file store into one of its own (store-convert.ts): that store,
    /// left as it was, and the signature of its files when they were copied, so a write that
    /// reached it afterwards (a released Orrery still running there) can be reported.
    pub converted_from: Option<StoreFormatMarkerConvertedFrom>,
}

impl Serialize for StoreFormatMarker {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("format", &1)?;
        map.serialize_entry("epoch", &self.epoch)?;
        map.serialize_entry("writtenBy", &self.written_by)?;
        map.serialize_entry("updatedAt", &self.updated_at)?;
        if let Some(value) = &self.backup {
            map.serialize_entry("backup", value)?;
        }
        if let Some(value) = &self.sqlite_id {
            map.serialize_entry("sqliteId", value)?;
        }
        if let Some(value) = &self.converted_from {
            map.serialize_entry("convertedFrom", value)?;
        }
        map.end()
    }
}

impl StoreFormatMarker {
    pub const FORMAT: i64 = 1;
}

impl StoreFormatMarker {
    /// The fields without a default. The others have theirs.
    pub fn new(epoch: String, written_by: String, updated_at: String) -> Self {
        Self {
            epoch,
            written_by,
            updated_at,
            backup: None,
            sqlite_id: None,
            converted_from: None,
        }
    }
}

/// On a store converted from a file store into one of its own (store-convert.ts): that store,
/// left as it was, and the signature of its files when they were copied, so a write that
/// reached it afterwards (a released Orrery still running there) can be reported.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreFormatMarkerConvertedFrom {
    pub store: String,
    pub signature: String,
    pub at: String,
}

/// `MarkerSchema`
pub static MARKER_SCHEMA: Schema = Schema::at(&super::GRAPH, 57);
orrery_schema::parsed!(StoreFormatMarker, MARKER_SCHEMA);
