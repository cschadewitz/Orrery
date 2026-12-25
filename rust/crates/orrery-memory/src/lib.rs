//! Project memory: service, briefs, tools, consolidation and the daemon's memory methods.
//!
//! Piece: PEERS. See rust/PORTING.md.

pub mod consolidation;
pub mod service;

pub use consolidation::*;
pub use service::*;

/// Types from this crate's Zod schemas: rust/schema-export/README.md.
#[rustfmt::skip]
#[allow(clippy::large_enum_variant, clippy::doc_lazy_continuation)]
pub mod generated;
