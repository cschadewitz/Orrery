//! The agent sessions of steps.

use std::rc::Rc;

use orrery_base::Result;
use orrery_model::{AgentNodeSubagents, AgentSelector};
use orrery_run::model::OpenSessionSubagent;
use orrery_run::orchestrator::{ForkPoint, StepFork};
use orrery_run::run_context::RunContext;
use orrery_run::step::{StepSession, StepSessionOptions};

use super::Orchestrator;

impl Orchestrator {
    pub(super) async fn open_session(
        &self,
        _rc: &Rc<RunContext>,
        _step_run_id: &str,
        _selector: &AgentSelector,
        _options: StepSessionOptions,
    ) -> Result<StepSession> {
        todo!("ENGINE: openSession")
    }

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
