//! What a step that forks an earlier step's session opens, and the roles it hands its agent.

use std::rc::Rc;

use orrery_base::Result;
use orrery_model::AgentNodeSubagents;
use orrery_run::model::OpenSessionSubagent;
use orrery_run::orchestrator::{ForkPoint, StepFork};
use orrery_run::run_context::RunContext;

use super::Orchestrator;

impl Orchestrator {
    pub(super) async fn forked(
        &self,
        _rc: &Rc<RunContext>,
        _step_run_id: &str,
        _from: &str,
        _at: ForkPoint,
    ) -> Result<StepFork> {
        todo!("ENGINE: prepareFork")
    }

    pub(super) fn resolved_subagents(
        &self,
        _rc: &RunContext,
        _step_run_id: &str,
        _roles: &[AgentNodeSubagents],
    ) -> Result<Vec<OpenSessionSubagent>> {
        todo!("ENGINE: resolveSubagents")
    }
}
