//! Agent Client Protocol sessions, provider quirks, agent profiles and live controls.
//!
//! Piece: ACP. See rust/PORTING.md.

pub mod acp_session;
mod pending;
pub mod ask_agent;
pub mod sdk;
pub mod tool_only;

pub use acp_session::open_acp_session;
