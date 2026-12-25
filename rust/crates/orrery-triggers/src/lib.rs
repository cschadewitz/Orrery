//! Feedback triggers: poll, batch, verify, publish and recover; the GitHub client and the Jev plugin.
//!
//! Piece: TRIGGERS. See rust/PORTING.md.

/// Types from this crate's Zod schemas: rust/schema-export/README.md.
#[rustfmt::skip]
#[allow(clippy::large_enum_variant, clippy::doc_lazy_continuation)]
pub mod generated;
pub mod address_feedback;
pub mod address_feedback_candidate;

pub mod batcher;
pub mod dispatcher;

pub mod github;
pub mod jev;
pub mod kepler;
pub mod profile;
pub mod publish;
pub mod recovery;
pub mod refinements;
pub mod router;
pub mod trusted_command;
pub mod verify_inputs;

#[cfg(test)]
mod testing;
