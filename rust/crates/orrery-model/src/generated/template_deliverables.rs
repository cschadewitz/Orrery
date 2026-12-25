//! Generated from packages/core/src/template/deliverables.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Deliverable {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub path: String,
    pub required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    /// Human-facing constraints copied from ArtifactValidation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required_fields: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field_values: Option<IndexMap<String, Vec<String>>>,
}

impl Deliverable {
    /// The fields without a default. The others have theirs.
    pub fn new(kind: String, path: String) -> Self {
        Self {
            kind,
            name: None,
            path,
            required: true,
            media_type: None,
            required_fields: None,
            field_values: None,
        }
    }
}

/// `DeliverableSchema`
pub static DELIVERABLE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2355);
orrery_schema::parsed!(Deliverable, DELIVERABLE_SCHEMA);
