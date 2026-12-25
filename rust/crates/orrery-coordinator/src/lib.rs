//! The coordinator service, gateway, watches, relays and the MCP operator toolsets.
//!
//! Piece: COORDINATOR. See rust/PORTING.md.

pub mod answers;
pub mod gateway;
pub mod held_messages;
pub mod memory;
mod pending;
pub mod publish;
mod schemas;
mod value;
pub mod views;
pub mod watches;

pub use pending::*;
/// Types from this crate's Zod schemas: rust/schema-export/README.md.
#[rustfmt::skip]
#[allow(clippy::large_enum_variant, clippy::doc_lazy_continuation)]
pub mod generated;
