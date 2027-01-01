//! The Claude Agent SDK driver: a client for the Node adapter process that holds the SDK.
//!
//! Piece: CLAUDE. See rust/PORTING.md.

pub mod adapter;
pub mod attestation;
pub mod audit_hooks;
pub mod config_options;
pub mod file_checkpoints;
pub mod host_grants;
pub mod launch;
pub mod launches;
pub mod live_controls;
pub mod mcp_servers;
pub mod orrery_tools;
pub mod permission_bridge;
pub mod prewarm;
pub mod process;
pub mod process_group;
pub mod questions;
pub mod refusal_fallback;
pub mod remote;
pub mod secrets;
pub mod session;
pub mod tool_only;
pub mod tool_telemetry;
pub mod usage;
pub mod windows_paths;

mod js;
#[cfg(test)]
mod testing;
