//! The Claude Agent SDK driver: a client for the Node adapter process that holds the SDK.
//!
//! Piece: CLAUDE. See rust/PORTING.md.

pub mod adapter;
pub mod process;
pub mod usage;

mod js;
#[cfg(test)]
mod testing;
