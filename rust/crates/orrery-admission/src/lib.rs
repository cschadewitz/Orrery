//! Configuration generations, admissions, retries, revisions, checkpoints, dry runs and the run controls over them.
//!
//! Piece: ADMISSION. See rust/PORTING.md.

pub mod admission_retry;
pub mod capabilities;
mod pending;
pub mod revision;
