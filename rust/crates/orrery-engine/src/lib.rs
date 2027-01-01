//! The orchestrator, node executors, run context, session slots, human input and workspaces.
//!
//! Piece: ENGINE. See rust/PORTING.md.

pub mod dry_run;
pub mod evals;
pub mod executors;
pub mod file_restore;
pub mod orchestrator;
pub mod pool_draining;
pub mod run_media;
pub mod session_model;
pub mod session_slots;
pub mod turn_limit;
pub mod workspace;

/// Types from this crate's Zod schemas: rust/schema-export/README.md.
#[rustfmt::skip]
#[allow(clippy::large_enum_variant, clippy::doc_lazy_continuation)]
pub mod generated;
