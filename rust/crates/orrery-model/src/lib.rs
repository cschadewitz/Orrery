//! Domain types generated from packages/core's schemas (and the store's), with their hand-written refinements.
//!
//! Piece: SCHEMA. See rust/PORTING.md.
//!
//! The generated types are here under their TypeScript names. rust/schema-export/README.md has the rules.

#[rustfmt::skip]
#[allow(clippy::large_enum_variant, clippy::doc_lazy_continuation, clippy::doc_overindented_list_items)]
pub mod generated;

pub use generated::*;

pub mod admission_retry;
pub mod artifact;
pub mod agent_own_memory;
pub mod capabilities;
pub mod command_words;
pub mod config;
pub mod continuation_admission;
pub mod coordinator;
pub mod elicitation;
pub mod features;
pub mod feedback_triggers;
pub mod hooks;
pub mod js;
pub mod peers;
pub mod permission;
pub mod permission_types;
pub mod planning;
pub mod recovery;
pub mod redact;
pub mod request;
pub mod revision_input;
pub mod run;
pub mod secrets;
pub mod submission;
pub mod workflow;
pub mod workflow_inputs;

pub mod refinements;
