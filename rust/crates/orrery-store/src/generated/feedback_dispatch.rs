//! Generated from packages/store/src/feedback-dispatch.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

/// The lane fence counter's document.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct StoredFeedbackFence {
    pub fence: i64,
}

impl Serialize for StoredFeedbackFence {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", "dispatch")?;
        map.serialize_entry("fence", &self.fence)?;
        map.end()
    }
}

impl StoredFeedbackFence {
    pub const ID: &'static str = "dispatch";
}

/// `StoredFeedbackFenceSchema`
pub static STORED_FEEDBACK_FENCE_SCHEMA: Schema = Schema::at(&super::GRAPH, 83);
orrery_schema::parsed!(StoredFeedbackFence, STORED_FEEDBACK_FENCE_SCHEMA);
