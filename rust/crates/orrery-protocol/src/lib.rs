//! The wire contract: types generated from packages/protocol, the envelope, the handshake and version rules.
//!
//! Piece: SCHEMA. See rust/PORTING.md.
//!
//! The generated types are here under their TypeScript names. rust/schema-export/README.md has the rules.

#[rustfmt::skip]
#[allow(clippy::large_enum_variant, clippy::doc_lazy_continuation, clippy::doc_overindented_list_items)]
pub mod generated;

pub mod first_run_fence;

pub use generated::*;
