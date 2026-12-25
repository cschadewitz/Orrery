//! What other pieces have not handed over yet, kept here so that nothing waits for it. Each goes
//! when the real one lands.

use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, json};
use orrery_contracts::agents::LocalMcpServer;
use orrery_guards::peer_tools::{ORRERY_PEERS_SERVER, is_orrery_peer_tool};
use orrery_model::{AgentSpec, AgentSpecCodexExecGate};

/// `offeredOrreryPeerTools`, from packages/agents/src/peer-tools-mcp.ts: the peer tools a session's
/// local servers offer, by tool name.
pub fn offered_orrery_peer_tools(servers: &[Rc<dyn LocalMcpServer>]) -> Vec<String> {
    servers
        .iter()
        .filter(|server| server.name() == ORRERY_PEERS_SERVER)
        .flat_map(|server| server.tools())
        .filter(|tool| is_orrery_peer_tool(ORRERY_PEERS_SERVER, &tool.name))
        .map(|tool| tool.name.clone())
        .collect()
}

/// `codexExecGateRefused(agent, "launch")`, from packages/agents/src/codex-exec-gate-session.ts.
pub fn codex_exec_gate_refused_at_launch(agent: &AgentSpec) -> Option<OrreryError> {
    match agent.codex_exec_gate? {
        AgentSpecCodexExecGate::Off => return None,
        AgentSpecCodexExecGate::Experimental => {}
    }
    Some(
        OrreryError::new(
            ErrorCode::NotSupported,
            format!(
                "agent {} has codexExecGate: experimental, but Orrery does not launch Codex on this route yet \
                 (#1026); the session factory names every reason. Orrery refuses the session rather than run Codex \
                 without its gate; remove codexExecGate to run the agent without it.",
                agent.id
            ),
        )
        .with_details(json!({ "agentId": agent.id })),
    )
}
