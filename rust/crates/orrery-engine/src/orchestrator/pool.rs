//! What an agent session has to wait for: the caps on open sessions.

use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{OrreryError, Result};
use orrery_contracts::agents::AgentHost;
use orrery_model::AgentSpec;
use orrery_run::run_context::RunContext;

use super::Orchestrator;
use crate::session_slots::{ConfiguredSessionLimits, SessionSlot};

impl Orchestrator {
    fn session_slot_wait_ms(&self) -> Option<i64> {
        match self.generations.get() {
            Some(generations) => {
                let limits = &generations.current().snapshot.config.limits;
                limits.as_ref().and_then(|limits| limits.agent_slot_wait_ms)
            }
            None => self.agent_slot_wait_ms,
        }
    }

    fn daemon_session_cap(&self) -> Option<i64> {
        match self.generations.get() {
            Some(generations) => {
                let limits = &generations.current().snapshot.config.limits;
                limits.as_ref().and_then(|limits| limits.max_agent_sessions)
            }
            None => self.max_agent_sessions,
        }
    }

    pub(super) fn configured_session_limits(&self) -> ConfiguredSessionLimits {
        let registry = match self.generations.get() {
            Some(generations) => generations.current().agents.clone(),
            None => self.agents.clone(),
        };
        let agents = registry.list_agents().into_iter();
        let hosts = registry.list_hosts().into_iter();
        ConfiguredSessionLimits {
            max_agent_sessions: self.daemon_session_cap(),
            agent_slot_wait_ms: self.session_slot_wait_ms(),
            agents: agents
                .filter_map(|agent| Some((agent.id.clone(), agent.max_sessions?)))
                .collect(),
            hosts: hosts
                .filter_map(|host| Some((host.id().to_owned(), host.spec().max_sessions()?)))
                .collect(),
        }
    }
}

/// Pool members a step already found unusable (#1237), by `remotes[]` id, and why.
pub(super) type Tried = IndexMap<String, OrreryError>;

/// The slot a session is opened in.
#[derive(Clone)]
pub(super) struct TakenSlot {
    pub slot: SessionSlot,
    /// The slot's remote was picked from its pool for this open: `poolPicks.has(slot)`.
    pub picked: bool,
}

impl Orchestrator {
    /// `takeSessionSlot`. `pinned`: the session will be pooled for the run, so its slot is held until
    /// the run ends.
    pub(super) async fn take_session_slot(
        &self,
        _rc: &Rc<RunContext>,
        _step_run_id: &str,
        _agent: &AgentSpec,
        _host: &Rc<dyn AgentHost>,
        _pinned: bool,
        _tried: &Tried,
    ) -> Result<TakenSlot> {
        todo!("ENGINE: takeSessionSlot")
    }

    /// `checkPick`.
    pub(super) fn check_pick(&self, _rc: &RunContext, _agent: &AgentSpec, _slot: &SessionSlot) -> Result<()> {
        todo!("ENGINE: checkPick")
    }

    /// `unconfirmedTeardown`.
    pub(super) fn unconfirmed_teardown(
        &self,
        _rc: &RunContext,
        _slot: &SessionSlot,
        _agent_id: &str,
        _session_id: Option<&str>,
        _error: &OrreryError,
    ) {
        todo!("ENGINE: unconfirmedTeardown")
    }
}

/// `isPoolAgent`.
pub(super) fn is_pool_agent(_agent: &AgentSpec) -> bool {
    todo!("ENGINE: isPoolAgent")
}

/// `poolMemberAgent`: the spec a pool agent's session opens with.
pub(super) fn pool_member_agent(_agent: AgentSpec, _member: Option<&str>) -> Result<AgentSpec> {
    todo!("ENGINE: poolMemberAgent")
}

/// `poolMemberFailure`: the id of the member whose session open failed, when the step may try another.
pub(super) fn pool_member_failure(_error: &OrreryError, _tried: &Tried) -> Option<String> {
    todo!("ENGINE: poolMemberFailure")
}

/// `markPoolMember`.
pub(super) fn mark_pool_member(_error: OrreryError, _member: Option<&str>) -> OrreryError {
    todo!("ENGINE: markPoolMember")
}
