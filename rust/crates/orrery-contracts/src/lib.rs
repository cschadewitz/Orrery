//! The traits and shared types that let the other crates meet without depending on one another.
//!
//! Piece: LEAD, except `acp` and `agents`, which ACP writes. See rust/PORTING.md.

pub mod acp;
pub mod agents;
