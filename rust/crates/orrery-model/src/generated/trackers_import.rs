//! Generated from packages/core/src/trackers/import.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

use super::model_trackers::TrackerItem;

/// The one link between a tracker item and Orrery's work item for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackerMapping {
    /// `trackerItemKey(item.ref)`.
    pub key: String,
    pub slug: String,
    /// Whether the tracker still has it here; see `TrackerLookup`. The last item read is kept.
    pub presence: TrackerMappingPresence,
    /// Where it moved to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub moved_to: Option<String>,
    /// Two different states of it were read with one update time, so which is newer cannot be told.
    /// `item` is the one read first. A `lookup` settles it: see `unsettledMappings`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unsettled: bool,
    pub item: TrackerItem,
}

impl TrackerMapping {
    /// The fields without a default. The others have theirs.
    pub fn new(key: String, slug: String, presence: TrackerMappingPresence, item: TrackerItem) -> Self {
        Self {
            key,
            slug,
            presence,
            moved_to: None,
            unsettled: false,
            item,
        }
    }
}

orrery_schema::string_enum! {
    /// Whether the tracker still has it here; see `TrackerLookup`. The last item read is kept.
    pub enum TrackerMappingPresence {
        Present = "present",
        Moved = "moved",
        Gone = "gone",
        NotVisible = "not-visible",
    }
}

/// `TrackerMappingSchema`
pub static TRACKER_MAPPING_SCHEMA: Schema = Schema::at(&super::GRAPH, 2453);
orrery_schema::parsed!(TrackerMapping, TRACKER_MAPPING_SCHEMA);
