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
pub mod feedback_files;
pub mod feedback_profile;
pub mod feedback_sealed_verify;
pub mod github;
pub mod intake_model;
pub mod jev;
pub mod kepler;
pub mod profile;
pub mod publish;
pub mod recovery;
pub mod refinements;
pub mod router;
pub mod trigger_admission;
pub mod trigger_principal;
pub mod trigger_publication;
pub mod trigger_recovery;
pub mod triggers_control;
pub mod triggers_model;
pub mod trusted_command;
pub mod verify_inputs;
pub mod workflow_nodes;

// Being written: each group compiles only with its own feature until it is whole.
#[cfg(feature = "wip-intake")]
pub mod feedback_intake;
#[cfg(feature = "wip-intake")]
pub mod feedback_reads;

#[cfg(feature = "wip-pipeline")]
pub mod feedback_pipeline;

#[cfg(test)]
mod testing;
