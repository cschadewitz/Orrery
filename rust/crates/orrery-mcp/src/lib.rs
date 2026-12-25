//! Model Context Protocol client, server and relay building blocks.
//!
//! Piece: ACP, and COORDINATOR for `session_toolset` and `stdio`. See rust/PORTING.md.

pub mod mcp_over_acp;
pub mod mcp_relay;
pub mod memory_tools_in_process;
pub mod peer_tools_mcp;
pub mod session_toolset;
pub mod stdio;

pub use mcp_over_acp::{McpMessageParams, McpOverAcpProvider, McpProtocolError, McpRequestHandler};
pub use mcp_relay::{
    AuthorizeRelayCall, McpRelay, McpRelayCall, McpRelayContext, McpRelayDispatch, McpRelayElicitation,
    McpRelayElicitationResult, McpRelayOperation, McpRelayOptions, McpRelayRequest, RelayElicit, RelayedMcpServer,
    call_local_mcp_tool, offered_orrery_memory_tools,
};
pub use memory_tools_in_process::{in_process_memory_server, memory_tool_policy_refusal};
pub use peer_tools_mcp::{
    PeerToolsMcpServer, PeerToolsMcpServerOptions, call_peer_tool, offered_orrery_peer_tools, peer_tool_result,
    peer_tools_for,
};
