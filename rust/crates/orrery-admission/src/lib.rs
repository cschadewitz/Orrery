//! Configuration generations, admissions, retries, revisions, checkpoints, dry runs and the run controls over them.
//!
//! Piece: ADMISSION. See rust/PORTING.md.

pub mod admission_execution;
pub mod admission_retry;
pub mod capabilities;
pub mod checkpoint_admission;
pub mod checkpoint_attempt;
pub mod checkpoint_attempts;
pub mod configuration_generation;
pub mod configuration_provenance;
pub mod continuation_admission;
pub mod direct_admission;
pub mod launch;
pub mod program;
pub mod recovery_preview;
pub mod request_admission_event;
pub mod revision;
mod strict;

pub use program::execute_accepted_submission;

/// Types from this crate's Zod schemas: rust/schema-export/README.md.
#[rustfmt::skip]
#[allow(clippy::large_enum_variant, clippy::doc_lazy_continuation)]
pub mod generated;

pub mod refinements;
