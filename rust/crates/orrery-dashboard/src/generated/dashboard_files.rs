//! Generated from packages/daemon/src/dashboard/files.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

use orrery_protocol::generated::files::FileRef;

/// What is kept of `artifacts.list`: no path, and no hash.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ArtifactsListed {
    pub artifacts: Vec<ArtifactsListedArtifacts>,
    pub total: f64,
}

/// The kinds of file a browser can be given: an explicit list, so that a kind added to `FileRef` is
/// refused here until someone decides otherwise. A file of the workspace is not one of them.
pub type DashboardFileRef = FileRef;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactsListedArtifacts {
    pub id: String,
    pub name: String,
    pub version: f64,
    pub media_type: String,
    pub size: f64,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub produced_by_step_run_id: Option<String>,
}

impl ArtifactsListedArtifacts {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, name: String, version: f64, media_type: String, size: f64, created_at: String) -> Self {
        Self {
            id,
            name,
            version,
            media_type,
            size,
            created_at,
            produced_by_step_run_id: None,
        }
    }
}

/// `DashboardFileRefSchema`
pub static DASHBOARD_FILE_REF_SCHEMA: Schema = Schema::at(&super::GRAPH, 1);
/// `ArtifactsListed`
pub static ARTIFACTS_LISTED_SCHEMA: Schema = Schema::at(&super::GRAPH, 7);
orrery_schema::parsed!(ArtifactsListed, ARTIFACTS_LISTED_SCHEMA);
