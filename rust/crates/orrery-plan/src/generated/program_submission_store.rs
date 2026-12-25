//! Generated from packages/engine/src/program/submission-store.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Admission {
    pub id: String,
    pub request_id: String,
    pub workspace_id: String,
    pub principal_id: String,
    pub workflow_id: String,
    pub workflow_version: String,
    pub workflow_revision: String,
    pub generation_id: String,
    pub created_at: String,
    /// v1 used a reserved var; v2 uses authenticated creation metadata outside workflow inputs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub correlation_version: Option<i64>,
    pub state: AdmissionState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// Reserved root identity for bounded retry reconciliation (never a wire input).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reserved_run_id: Option<String>,
}

impl Admission {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        request_id: String,
        workspace_id: String,
        principal_id: String,
        workflow_id: String,
        workflow_version: String,
        workflow_revision: String,
        generation_id: String,
        created_at: String,
        state: AdmissionState,
    ) -> Self {
        Self {
            id,
            request_id,
            workspace_id,
            principal_id,
            workflow_id,
            workflow_version,
            workflow_revision,
            generation_id,
            created_at,
            correlation_version: None,
            state,
            run_id: None,
            reserved_run_id: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum AdmissionState {
        Prepared = "prepared",
        Accepted = "accepted",
        RecoverableFailure = "recoverable-failure",
    }
}

/// `AdmissionSchema`
pub static ADMISSION_SCHEMA: Schema = Schema::at(&super::GRAPH, 51);
orrery_schema::parsed!(Admission, ADMISSION_SCHEMA);
