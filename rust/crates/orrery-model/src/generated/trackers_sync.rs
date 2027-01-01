//! Generated from packages/core/src/trackers/sync.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

use super::model_trackers::{TrackerCheckpoint, TrackerSource};
use super::trackers_import::TrackerMapping;

/// One source this workspace reads, with every link made from it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackerSourceRecord {
    /// `trackerRecordId(source)`: one record for each source.
    pub id: String,
    /// Which adding of the source this is. The id is the source's, so one that was removed and added
    /// again has the same id and starts at revision 1 again; this is new each time.
    pub creation: String,
    /// Goes up by one with each save, and is what the next save names.
    pub revision: i64,
    pub source: TrackerSource,
    /// What people call it, such as `acme/widgets`. Display only: it can be renamed.
    pub name: String,
    /// The id of the configured secret its token is read from. Never the token.
    pub secret: String,
    /// Only an `on` source is synced.
    pub state: TrackerSourceRecordState,
    /// When an import was last shown in full. A source is turned on only after one.
    pub previewed_at: Option<String>,
    pub created_at: String,
    /// Everything before this is in `mappings`. Absent until a first read finishes.
    pub checkpoint: Option<TrackerCheckpoint>,
    /// A full scan that is not finished: how far it is, and the keys it has come across.
    pub scan: Option<TrackerSourceRecordScan>,
    pub last_sync_at: Option<String>,
    pub last_full_at: Option<String>,
    pub mappings: Vec<TrackerMapping>,
}

impl Serialize for TrackerSourceRecord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("creation", &self.creation)?;
        map.serialize_entry("revision", &self.revision)?;
        map.serialize_entry("source", &self.source)?;
        map.serialize_entry("name", &self.name)?;
        map.serialize_entry("secret", &self.secret)?;
        map.serialize_entry("state", &self.state)?;
        if let Some(value) = &self.previewed_at {
            map.serialize_entry("previewedAt", value)?;
        }
        map.serialize_entry("createdAt", &self.created_at)?;
        if let Some(value) = &self.checkpoint {
            map.serialize_entry("checkpoint", value)?;
        }
        if let Some(value) = &self.scan {
            map.serialize_entry("scan", value)?;
        }
        if let Some(value) = &self.last_sync_at {
            map.serialize_entry("lastSyncAt", value)?;
        }
        if let Some(value) = &self.last_full_at {
            map.serialize_entry("lastFullAt", value)?;
        }
        map.serialize_entry("mappings", &self.mappings)?;
        map.end()
    }
}

impl TrackerSourceRecord {
    pub const VERSION: i64 = 1;
}

impl TrackerSourceRecord {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        creation: String,
        revision: i64,
        source: TrackerSource,
        name: String,
        secret: String,
        state: TrackerSourceRecordState,
        created_at: String,
        mappings: Vec<TrackerMapping>,
    ) -> Self {
        Self {
            id,
            creation,
            revision,
            source,
            name,
            secret,
            state,
            previewed_at: None,
            created_at,
            checkpoint: None,
            scan: None,
            last_sync_at: None,
            last_full_at: None,
            mappings,
        }
    }
}

orrery_schema::string_enum! {
    /// Only an `on` source is synced.
    pub enum TrackerSourceRecordState {
        Off = "off",
        On = "on",
    }
}

/// A full scan that is not finished: how far it is, and the keys it has come across.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerSourceRecordScan {
    pub checkpoint: TrackerCheckpoint,
    pub seen: Vec<String>,
}

/// `Timestamp`
pub static TIMESTAMP_SCHEMA: Schema = Schema::at(&super::GRAPH, 2471);
/// `TrackerSourceRecordSchema`
pub static TRACKER_SOURCE_RECORD_SCHEMA: Schema = Schema::at(&super::GRAPH, 2478);
orrery_schema::parsed!(TrackerSourceRecord, TRACKER_SOURCE_RECORD_SCHEMA);
