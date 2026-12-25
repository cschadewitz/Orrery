//! Stand-ins for generated types that this crate's hand-written modules name. SCHEMA's generated
//! types replace them, under the same names at the crate root; this module then goes.

use indexmap::IndexMap;
use orrery_base::{Json, JsonObject};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MutationActor {
    pub principal_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<Json>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunOrigin {
    pub workspace_id: String,
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_run_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunCoordinatorAttribution {
    Verified,
    CallerReported,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunCoordinator {
    pub workspace_id: String,
    pub thread_id: String,
    pub action_id: String,
    pub attribution: RunCoordinatorAttribution,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunCollaboration {
    pub group: String,
    pub workspace_id: String,
    pub scope_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RunOverridesModel {
    Id(String),
    ByAgent(IndexMap<String, String>),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roles: Option<IndexMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<RunOverridesModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_workflow: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_pack: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubmissionCommand {
    pub title: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Json>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_workflow_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_config_generation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vars: Option<JsonObject>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overrides: Option<RunOverrides>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator: Option<RunCoordinator>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorkflowInputSchema(pub Json);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "lowercase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum RevisionCapabilityPayload {
    Text {
        max_bytes: i64,
    },
    Values {
        input_schema: WorkflowInputSchema,
        max_bytes: i64,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RevisionComposition {
    #[default]
    ReplaceRevisionSlot,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RevisionCapability {
    pub action_id: String,
    pub destination_node_id: String,
    pub payload: RevisionCapabilityPayload,
    pub composition: RevisionComposition,
}
