//! The names of Orrery's peer tools (#376), from packages/agents/src/peer-tools.ts.

use orrery_model::PEER_TOOL_NAMES;

/// The relay's local server, and the shim's server name, as agents see it.
pub const ORRERY_PEERS_SERVER: &str = "orrery-peers";

/// Whether `server`/`tool` is one of the peer tools on the relay's or the shim's server.
pub fn is_orrery_peer_tool(server: &str, tool: &str) -> bool {
    server == ORRERY_PEERS_SERVER && PEER_TOOL_NAMES.contains(&tool)
}
