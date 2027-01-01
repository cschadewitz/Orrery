//! One loaded configuration, from packages/engine/src/configuration-generation.ts.

use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{Json, Result};
use orrery_core::template::PromptTemplate;
use orrery_model::AgentSpec;
use serde::{Deserialize, Serialize};

use crate::model::{AgentRegistry, OrreryConfig, TemplateRegistry, WorkflowDefinition, WorkflowRegistry};
use crate::step::NodeExecutorRegistry;

/// Which workflow, which version of it, and the digest of its content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowIdentity {
    pub id: String,
    pub version: String,
    pub revision: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceInputs {
    pub config_dir: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kepler_task_dir: Option<String>,
}

/// What a generation is made from, as the protected execution store keeps it.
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
    pub workspace_inputs: Option<WorkspaceInputs>,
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
    /// Protected inputs only. No descriptor fields are included in public provenance. Each is a
    /// `PluginRestorationRecord`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_restoration: Option<Vec<Json>>,
}

/// A configuration a run was admitted under, with the registries made from it. Two runs share a
/// generation when they hold the same `Rc`.
#[derive(Clone)]
pub struct GenerationMaterial {
    pub snapshot: Rc<GenerationSnapshot>,
    pub agents: Rc<AgentRegistry>,
    pub workflows: Rc<WorkflowRegistry>,
    pub templates: Rc<TemplateRegistry>,
    pub executors: Option<Rc<NodeExecutorRegistry>>,
}

/// The configurations this daemon holds, as the orchestrator uses them. ADMISSION's
/// `ConfigurationGenerations` implements it.
#[async_trait(?Send)]
pub trait Generations {
    /// The one new runs are admitted under.
    fn current(&self) -> Rc<GenerationMaterial>;
    /// The one a run was admitted under, by its snapshot id. Fails when it cannot be made again.
    async fn restore(&self, id: &str) -> Result<Rc<GenerationMaterial>>;
}
