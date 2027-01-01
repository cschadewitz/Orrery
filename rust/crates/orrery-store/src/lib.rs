//! File-backed and in-memory stores: events, artifacts, documents, claims, leases, journals and inboxes.
//!
//! Piece: STORE. See rust/PORTING.md.
//!
//! [`Stores`] is what the rest of the daemon holds: one trait object for each seam. Every trait
//! here is implemented by a memory store and a file store, and by the SQLite backend in
//! orrery-store-format where that has its own.

mod files;
mod queue;
mod schemas;

pub mod admission_retry_store;
pub mod artifact_store;
mod body_identity;
pub mod claim_store;
pub mod continuation_admission_store;
pub mod coordinator_store;
pub mod document_store;
pub mod durable_inbox;
pub mod effect_outbox;
mod event_log;
pub mod event_store;
pub mod execution_store;
pub mod experiment_store;
pub mod feedback_binding_store;
pub mod feedback_dispatch;
pub mod feedback_lane_store;
pub mod hook_interpreter;
pub mod hook_journal;
pub mod hook_pinned_program;
pub mod hook_trust_store;
pub mod intake_journal;
pub mod intake_payloads;
pub mod jsonl_event_store;
pub mod jsonl_log;
pub mod lease_store;
pub mod mailbox_store;
pub mod media_store;
pub mod memory_store;
pub mod memory_usage;
pub mod plan_store;
pub mod private_copy;
pub mod protected_event_store;
pub mod run_memo;
pub mod store_agent_areas;
pub mod store_backend;
pub mod store_contracts;
pub mod store_writers;
pub mod tool_telemetry_store;
pub mod ui_view_store;
pub mod usage_ledger_store;
pub mod user_memory_home;
pub mod workflow_store;
pub mod workspace_identity;

pub use admission_retry_store::*;
pub use artifact_store::*;
pub use claim_store::*;
pub use continuation_admission_store::*;
pub use coordinator_store::*;
pub use document_store::*;
pub use durable_inbox::*;
pub use effect_outbox::*;
pub use event_store::*;
pub use execution_store::*;
pub use experiment_store::*;
pub use feedback_binding_store::*;
pub use feedback_dispatch::*;
pub use feedback_lane_store::*;
pub use generated::*;
pub use hook_interpreter::*;
pub use hook_journal::*;
pub use hook_pinned_program::*;
pub use hook_trust_store::*;
pub use intake_journal::*;
pub use intake_payloads::*;
pub use jsonl_event_store::*;
pub use jsonl_log::*;
pub use lease_store::*;
pub use mailbox_store::*;
pub use media_store::*;
pub use memory_store::*;
pub use memory_usage::*;
pub use plan_store::*;
pub use private_copy::*;
pub use protected_event_store::*;
pub use run_memo::{RunMemo, of_each_run};
pub use store_agent_areas::*;
pub use store_backend::*;
pub use store_contracts::*;
pub use store_writers::*;
pub use tool_telemetry_store::*;
pub use ui_view_store::*;
pub use usage_ledger_store::*;
pub use user_memory_home::*;
pub use workflow_store::*;
pub use workspace_identity::*;

// These come generated too, with plain JSON where the module has the type it holds.
pub use durable_inbox::{InboxCursorRecord, InboxFenceRecord};
pub use effect_outbox::{FeedbackEffectRecord, HookHttpEffectRecord, HookMcpEffectRecord};

// The outbox is generic over its records; the generated types of the same names are one record as JSON.

/// Types from this crate's Zod schemas: rust/schema-export/README.md.
#[rustfmt::skip]
#[allow(clippy::large_enum_variant, clippy::doc_lazy_continuation)]
pub mod generated;

pub mod refinements;
