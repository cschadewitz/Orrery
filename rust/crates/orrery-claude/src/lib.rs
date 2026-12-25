//! The Claude Agent SDK driver: a client for the Node adapter process that holds the SDK.
//!
//! Piece: CLAUDE. See rust/PORTING.md.

pub mod adapter;
pub mod attestation;
pub mod config_options;
pub mod file_checkpoints;
pub mod launch;
pub mod live_controls;
pub mod mcp_servers;
pub mod process;
pub mod refusal_fallback;
pub mod tool_only;
pub mod usage;
pub mod windows_paths;

mod js;
mod pending;
#[cfg(test)]
mod testing;
