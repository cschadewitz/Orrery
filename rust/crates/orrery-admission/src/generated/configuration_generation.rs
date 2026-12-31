//! Generated from packages/engine/src/configuration-generation.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

use orrery_hooks::generated::plugin::PluginRestorationRecord;
use orrery_model::generated::config::OrreryConfig;
use orrery_model::generated::model_agent::AgentSpec;
use orrery_model::generated::model_workflow::WorkflowDefinition;
use orrery_model::generated::template_registry::PromptTemplate;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowIdentity {
    pub id: String,
    pub version: String,
    pub revision: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerationSnapshot {
    pub id: String,
    pub saved_revision: String,
    pub config: OrreryConfig,
    pub workflows: Vec<WorkflowIdentity>,
    /// Protected definitions avoid reserving every loaded version merely by booting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_definitions: Option<Vec<WorkflowDefinition>>,
    pub templates: Vec<PromptTemplate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_inputs: Option<GenerationSnapshotWorkspaceInputs>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_binding: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_fingerprint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_bootstrap_bound: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_hosts: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_agents: Option<Vec<AgentSpec>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_roles: Option<IndexMap<String, String>>,
    /// Protected inputs only. No descriptor fields are included in public provenance.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_restoration: Option<Vec<PluginRestorationRecord>>,
}

impl GenerationSnapshot {
    /// The fields without a default. The others have theirs.
    pub fn new(
        id: String,
        saved_revision: String,
        config: OrreryConfig,
        workflows: Vec<WorkflowIdentity>,
        templates: Vec<PromptTemplate>,
    ) -> Self {
        Self {
            id,
            saved_revision,
            config,
            workflows,
            workflow_definitions: None,
            templates,
            workspace_inputs: None,
            runtime_binding: None,
            runtime_fingerprint: None,
            runtime_bootstrap_bound: None,
            runtime_hosts: None,
            effective_agents: None,
            effective_roles: None,
            plugin_restoration: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateIssue {
    pub path: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerationSnapshotWorkspaceInputs {
    pub config_dir: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kepler_task_dir: Option<String>,
}

impl GenerationSnapshotWorkspaceInputs {
    /// The fields without a default. The others have theirs.
    pub fn new(config_dir: String) -> Self {
        Self {
            config_dir,
            kepler_task_dir: None,
        }
    }
}

/// `WorkflowIdentitySchema`
pub static WORKFLOW_IDENTITY_SCHEMA: Schema = Schema::at(&super::GRAPH, 4);
/// `GenerationSnapshotSchema`
pub static GENERATION_SNAPSHOT_SCHEMA: Schema = Schema::at(&super::GRAPH, 34);
/// `CandidateIssueSchema`
pub static CANDIDATE_ISSUE_SCHEMA: Schema = Schema::at(&super::GRAPH, 35);
orrery_schema::parsed!(WorkflowIdentity, WORKFLOW_IDENTITY_SCHEMA);
orrery_schema::parsed!(GenerationSnapshot, GENERATION_SNAPSHOT_SCHEMA);
orrery_schema::parsed!(CandidateIssue, CANDIDATE_ISSUE_SCHEMA);
