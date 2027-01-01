//! Generated from packages/protocol/src/views.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewError {
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactView {
    pub id: String,
    pub kind: String,
    /// Logical name within the run (`spec`, `review-2`); the label a chip shows.
    pub name: String,
    /// Monotonic per (run, name): the version a deep link addresses.
    pub version: i64,
    pub media_type: String,
    pub size: i64,
    /// Absolute path on the producing host, when it was materialised as a file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub produced_by_step_run_id: Option<String>,
    /// The body's sha256, hex (protocol 2.4): what a copy of the artifact is checked against.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
}

impl ArtifactView {
    /// The fields without a default. The others have theirs.
    pub fn new(
        id: String,
        kind: String,
        name: String,
        version: i64,
        media_type: String,
        size: i64,
        created_at: String,
    ) -> Self {
        Self {
            id,
            kind,
            name,
            version,
            media_type,
            size,
            path: None,
            created_at,
            produced_by_step_run_id: None,
            content_hash: None,
        }
    }
}

/// The work item a run or a claim is about, as the object header shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkItemView {
    pub id: String,
    pub slug: String,
    pub title: String,
    pub status: String,
}

/// `ViewErrorSchema`
pub static VIEW_ERROR_SCHEMA: Schema = Schema::at(&super::GRAPH, 8);
/// `ArtifactViewSchema`
pub static ARTIFACT_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 12);
/// `WorkItemViewSchema`
pub static WORK_ITEM_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 13);
orrery_schema::parsed!(ViewError, VIEW_ERROR_SCHEMA);
orrery_schema::parsed!(ArtifactView, ARTIFACT_VIEW_SCHEMA);
orrery_schema::parsed!(WorkItemView, WORK_ITEM_VIEW_SCHEMA);
