//! What a step's session is given: its MCP servers, skills, secrets and caps.

use std::rc::Rc;

use indexmap::IndexMap;
use orrery_admission::capabilities::skills::DeliveredSkill;
use orrery_base::{JsonObject, LocalBoxFuture, Result};
use orrery_contracts::agents::AgentHost;
use orrery_model::capabilities::{ResolvedMcpServer, ResolvedSkill};
use orrery_model::{AgentSpec, AgentSpecClaudeCode, McpServerConfig, SecretRef, StepLimits};
use orrery_run::run_context::RunContext;

use super::Orchestrator;

/// `stepCapabilities`' answer.
pub(super) struct StepCapabilities {
    pub mcp_servers: Vec<McpServerConfig>,
    pub catalog: Vec<ResolvedMcpServer>,
    pub skills: Vec<ResolvedSkill>,
    pub key: String,
}

/// Asks the use decision for a session's catalog capabilities again.
pub(super) type Authorize = Rc<dyn Fn() -> LocalBoxFuture<'static, Result<()>>>;

/// `deliverCatalog`'s answer.
pub(super) struct Delivered {
    pub mcp_servers: Vec<McpServerConfig>,
    /// By id.
    pub skills: IndexMap<String, DeliveredSkill>,
    pub authorize: Option<Authorize>,
}

impl Orchestrator {
    /// `stepOutputSchema`.
    pub(super) fn step_output_schema(&self, _rc: &RunContext, _node_id: &str) -> Option<JsonObject> {
        todo!("ENGINE: stepOutputSchema")
    }

    /// `stepCaps`.
    pub(super) fn step_caps(
        &self,
        _rc: &RunContext,
        _node_id: &str,
        _agent: &AgentSpec,
        _orrery: Option<&StepLimits>,
    ) -> Result<Option<AgentSpecClaudeCode>> {
        todo!("ENGINE: stepCaps")
    }

    /// `stepSecretEnv`.
    pub(super) fn step_secret_env(
        &self,
        _rc: &RunContext,
        _node_id: &str,
        _agent: &AgentSpec,
    ) -> Result<Option<IndexMap<String, SecretRef>>> {
        todo!("ENGINE: stepSecretEnv")
    }

    /// `stepCapabilities`.
    pub(super) fn step_capabilities(
        &self,
        _rc: &RunContext,
        _node_id: &str,
        _agent: &AgentSpec,
    ) -> Result<StepCapabilities> {
        todo!("ENGINE: stepCapabilities")
    }

    /// `deliverCatalog`.
    pub(super) async fn deliver_catalog(
        &self,
        _rc: &RunContext,
        _node_id: &str,
        _agent: &AgentSpec,
        _host: &Rc<dyn AgentHost>,
        _capabilities: &StepCapabilities,
    ) -> Result<Delivered> {
        todo!("ENGINE: deliverCatalog")
    }
}
