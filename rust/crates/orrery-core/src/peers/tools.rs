//! The five peer tools' names (ADR 0013, "Peer tools"), the one definition every route shares.
//! Arguments come from an agent, so they are untrusted and bounded by their schemas. None names a
//! sender: the engine binds every call to the calling session's participant and generation.

use super::stand_in::text_enum;

text_enum!(PeerToolName {
    PeersList = "peers_list",
    PeerSend = "peer_send",
    InboxRead = "inbox_read",
    InboxWait = "inbox_wait",
    InboxAck = "inbox_ack",
});

/// In the order the tools are listed.
pub const PEER_TOOL_NAMES: &[PeerToolName] = PeerToolName::ALL;

pub fn is_peer_tool_name(name: &str) -> bool {
    PeerToolName::parse(name).is_some()
}
