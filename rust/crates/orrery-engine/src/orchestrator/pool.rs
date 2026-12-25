//! What an agent session has to wait for: the caps on open sessions.

use super::Orchestrator;
use crate::session_slots::ConfiguredSessionLimits;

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
