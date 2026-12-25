//! What a host, a process and an agent session look like to the engine, whichever driver is behind
//! them. From packages/agents/src/host.ts, session.ts, live-controls.ts and acp-session.ts.
//!
//! Piece: ACP. `local_mcp` and `usage_limits` are written by CODEX.

pub mod local_mcp;
pub mod usage_limits;

pub use local_mcp::{
    LocalMcpCallContext, LocalMcpContent, LocalMcpServer, LocalMcpServerInfo, LocalMcpStdioFallback, LocalMcpTool,
    LocalMcpToolResult,
};
pub use usage_limits::{AgentUsageLimits, AgentUsageWindow, usage_windows_below};
