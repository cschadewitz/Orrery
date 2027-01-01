//! Project memory: service, briefs, tools, consolidation and the daemon's memory methods.
//!
//! Piece: PEERS. See rust/PORTING.md.

pub mod consolidation;
pub mod consolidation_run;
pub mod memory_tools;
pub mod service;

pub use consolidation::*;
pub use consolidation_run::*;
pub use memory_tools::*;
pub use service::*;

/// Types from this crate's Zod schemas: rust/schema-export/README.md.
#[rustfmt::skip]
#[allow(clippy::large_enum_variant, clippy::doc_lazy_continuation)]
pub mod generated;
