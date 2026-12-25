//! The daemon's read models: runs, operator reads, plan, search, agents, usage.
//!
//! Piece: SCHEMA. See rust/PORTING.md.

pub mod read_projections;

/// Types from this crate's Zod schemas: rust/schema-export/README.md.
#[rustfmt::skip]
#[allow(clippy::large_enum_variant, clippy::doc_lazy_continuation)]
pub mod generated;

pub mod refinements;
