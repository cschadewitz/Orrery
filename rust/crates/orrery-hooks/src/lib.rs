//! Hook running and containment, dispatch, gates, the lifecycle bus and the JavaScript plugin host client.
//!
//! Piece: HOOKS. See rust/PORTING.md.

pub mod hook_runner;
pub mod lifecycle;
mod schemas;

/// Types from this crate's Zod schemas: rust/schema-export/README.md.
#[rustfmt::skip]
#[allow(clippy::large_enum_variant, clippy::doc_lazy_continuation)]
pub mod generated;

pub mod refinements;
