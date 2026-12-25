//! Session toolsets (#1855; experimental flag `peer-collaboration` for the `peers` toolset), from
//! packages/protocol/src/session-tools.ts: what a stdio MCP server launched beside an agent
//! (`orrery mcp --toolset <name>`) may ask the daemon, authenticated by a short-lived session
//! capability token and nothing else.
//!
//! A session token is not a principal credential. It is bound to one subject (a peer participant at
//! one generation, say) and one toolset, and the daemon takes it only on `SESSION_RPC_PATH`, a path
//! apart from `/rpc`, from a loopback peer, for the methods of its toolset: every other use is refused
//! exactly as an unknown token. The daemon keeps only the token's digest.

use crate::generated::PEERS_TOOL_CALL_METHOD;

orrery_schema::string_enum! {
    /// The toolsets, by `--toolset` name.
    pub enum SessionToolsetName {
        Peers = "peers",
    }
}

impl SessionToolsetName {
    /// The subject kind a token must name.
    pub const fn subject_kind(self) -> &'static str {
        match self {
            Self::Peers => "peer-participant",
        }
    }

    /// The toolset's own call method.
    pub const fn call_method(self) -> &'static str {
        match self {
            Self::Peers => PEERS_TOOL_CALL_METHOD,
        }
    }
}
