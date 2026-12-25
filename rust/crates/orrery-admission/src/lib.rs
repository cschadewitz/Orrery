//! Configuration generations, admissions, retries, revisions, checkpoints, dry runs and the run controls over them.
//!
//! Piece: ADMISSION. See rust/PORTING.md.

pub mod admission_retry;
pub mod capabilities;
pub mod continuation_admission;
pub mod launch;
mod pending;
pub mod revision;
mod strict;

/// Types from this crate's Zod schemas: rust/schema-export/README.md.
#[rustfmt::skip]
#[allow(clippy::large_enum_variant, clippy::doc_lazy_continuation)]
pub mod generated;

pub mod refinements;
