//! What a host, a process and an agent session look like to the engine, whichever driver is behind
//! them. From packages/agents/src/host.ts, session.ts, live-controls.ts and acp-session.ts.
//!
//! Piece: ACP. `local_mcp` is written by CODEX, and `host`, `process` and `registry` by HOSTS.

pub mod config_options;
pub mod hook_telemetry;
pub mod host;
pub mod judge;
pub mod live_controls;
pub mod local_mcp;
pub mod model;
pub mod open_session;
pub mod owned_fs;
pub mod permission;
pub mod process;
pub mod registry;
pub mod secrets;
pub mod session;
pub mod tool_hooks;
pub mod update_media;
pub mod usage_limits;

pub use config_options::*;
pub use hook_telemetry::*;
pub use host::*;
pub use judge::*;
pub use live_controls::*;
pub use local_mcp::{
    LocalMcpCallContext, LocalMcpContent, LocalMcpServer, LocalMcpServerInfo, LocalMcpStdioFallback, LocalMcpTool,
    LocalMcpToolResult,
};
pub use model::*;
pub use open_session::*;
pub use owned_fs::*;
pub use permission::*;
pub use process::*;
pub use registry::*;
pub use secrets::*;
pub use session::*;
pub use tool_hooks::*;
pub use update_media::*;
pub use usage_limits::*;
