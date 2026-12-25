//! The orchestrator, node executors, run context, session slots, human input and workspaces.
//!
//! Piece: ENGINE. See rust/PORTING.md.

pub mod dry_run;
pub mod executors;
mod pending;
pub mod file_restore;
pub mod pool_draining;
pub mod session_slots;
pub mod workspace;

/// Types from this crate's Zod schemas: rust/schema-export/README.md.
#[rustfmt::skip]
#[allow(clippy::large_enum_variant, clippy::doc_lazy_continuation)]
pub mod generated;

/// Separates the parts of an inline graph's id: `parent::node::branch`.
pub(crate) const INLINE_SEP: &str = "::";
