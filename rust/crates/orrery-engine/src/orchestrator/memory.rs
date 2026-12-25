//! What project memory gives a step's session, and what a memory consolidation may spend.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::Result;
use orrery_contracts::agents::LocalMcpServer;
use orrery_model::StepLimits;
use orrery_run::run_context::RunContext;

use super::Orchestrator;

/// `consolidationLimits`' answer. Dropping it, or `release`, gives back what was reserved.
pub(super) struct ConsolidationHold {
    pub limits: StepLimits,
    pub release: Box<dyn FnOnce()>,
}

impl Orchestrator {
    /// `memoryToolServers`. `step_run_id`: the step the session works on now. `session_id`: the
    /// session's id, once it is open.
    pub(super) fn memory_tool_servers(
        &self,
        _rc: &Rc<RunContext>,
        _agent_id: &str,
        _step_run_id: &Rc<RefCell<String>>,
        _session_id: Rc<dyn Fn() -> String>,
    ) -> Vec<Rc<dyn LocalMcpServer>> {
        todo!("ENGINE: memoryToolServers")
    }

    /// `memoryToolsOffered`.
    pub(super) fn memory_tools_offered(&self, _rc: &RunContext) -> bool {
        todo!("ENGINE: memoryToolsOffered")
    }

    /// `consolidationLimits`.
    pub(super) async fn consolidation_limits(
        &self,
        _rc: &Rc<RunContext>,
        _step_run_id: &str,
    ) -> Result<Option<ConsolidationHold>> {
        todo!("ENGINE: consolidationLimits")
    }

    /// `rememberSecrets`.
    pub(super) fn remember_secrets(&self, _rc: &Rc<RunContext>, _values: &[String]) {
        todo!("ENGINE: rememberSecrets")
    }
}
