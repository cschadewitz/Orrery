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
pub mod workflow_nodes;

// Being written: each group compiles only with its own feature until it is whole.
#[cfg(feature = "wip-models")]
pub mod intake_model;
#[cfg(feature = "wip-models")]
pub mod triggers_control;
#[cfg(feature = "wip-models")]
pub mod triggers_model;

#[cfg(feature = "wip-admission")]
pub mod trigger_admission;
#[cfg(feature = "wip-admission")]
pub mod trigger_principal;
#[cfg(feature = "wip-admission")]
pub mod trigger_publication;
#[cfg(feature = "wip-admission")]
pub mod trigger_recovery;

#[cfg(feature = "wip-host")]
pub mod feedback_profile;
#[cfg(feature = "wip-host")]
pub mod feedback_sealed_verify;

#[cfg(feature = "wip-pipeline")]
pub mod feedback_files;
#[cfg(feature = "wip-pipeline")]
pub mod feedback_intake;
#[cfg(feature = "wip-pipeline")]
pub mod feedback_pipeline;
#[cfg(feature = "wip-pipeline")]
pub mod feedback_reads;

#[cfg(test)]
mod testing;
