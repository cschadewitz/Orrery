//! Generated from packages/store/src/feedback-binding-store.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

use orrery_model::generated::model_feedback_triggers::FeedbackBinding;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct File {
    pub bindings: Vec<FeedbackBinding>,
}

impl Serialize for File {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("bindings", &self.bindings)?;
        map.end()
    }
}

impl File {
    pub const VERSION: i64 = 1;
}

/// `FileSchema`
pub static FILE_SCHEMA: Schema = Schema::at(&super::GRAPH, 81);
orrery_schema::parsed!(File, FILE_SCHEMA);
