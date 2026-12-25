//! The five peer tools' names (ADR 0013, "Peer tools"), the one definition every route shares.
//! Arguments come from an agent, so they are untrusted and bounded by their schemas. None names a
//! sender: the engine binds every call to the calling session's participant and generation.

use orrery_model::PeerToolName;

pub fn is_peer_tool_name(name: &str) -> bool {
    PeerToolName::parse(name).is_some()
}
