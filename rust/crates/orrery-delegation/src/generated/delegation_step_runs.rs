//! Generated from packages/daemon/src/delegation/step-runs.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepRun {
    pub parent_run_id: String,
    pub step_run_id: String,
    /// The remote's id in this daemon's configuration.
    pub profile: String,
    pub remote_run_id: String,
    /// The workspace and the principal there that the run was admitted under.
    pub workspace_id: String,
    pub principal_id: String,
}

impl Serialize for StepRun {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("parentRunId", &self.parent_run_id)?;
        map.serialize_entry("stepRunId", &self.step_run_id)?;
        map.serialize_entry("profile", &self.profile)?;
        map.serialize_entry("remoteRunId", &self.remote_run_id)?;
        map.serialize_entry("workspaceId", &self.workspace_id)?;
        map.serialize_entry("principalId", &self.principal_id)?;
        map.end()
    }
}

impl StepRun {
    pub const VERSION: i64 = 1;
}

/// `StepRunSchema`
pub static STEP_RUN_SCHEMA: Schema = Schema::at(&super::GRAPH, 16);
orrery_schema::parsed!(StepRun, STEP_RUN_SCHEMA);
