//! The agent sessions of steps.

use std::rc::Rc;

use orrery_base::Result;
use orrery_model::AgentSelector;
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
}
