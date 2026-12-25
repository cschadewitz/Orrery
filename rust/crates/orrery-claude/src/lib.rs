//! The Claude Agent SDK driver: a client for the Node adapter process that holds the SDK.
//!
//! Piece: CLAUDE. See rust/PORTING.md.

pub mod adapter;
pub mod config_options;
pub mod live_controls;
pub mod process;
pub mod usage;
pub mod windows_paths;

mod js;
#[cfg(test)]
mod testing;
