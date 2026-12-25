//! Model Context Protocol client, server and relay building blocks.
//!
//! Piece: ACP, and COORDINATOR for `session_toolset` and `stdio`. See rust/PORTING.md.

pub mod mcp_over_acp;
pub mod mcp_relay;
pub mod session_toolset;
pub mod stdio;
pub mod peer_tools_mcp;

pub use mcp_over_acp::{McpMessageParams, McpOverAcpProvider, McpProtocolError, McpRequestHandler};
pub use mcp_relay::{
    AuthorizeRelayCall, McpRelay, McpRelayCall, McpRelayContext, McpRelayDispatch, McpRelayElicitation,
    McpRelayElicitationResult, McpRelayOperation, McpRelayOptions, McpRelayRequest, RelayElicit, RelayedMcpServer,
    offered_orrery_memory_tools,
};
pub use peer_tools_mcp::{
    PeerToolsMcpServer, PeerToolsMcpServerOptions, call_peer_tool, offered_orrery_peer_tools, peer_tool_result,
    peer_tools_for,
};
