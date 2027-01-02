//! packages/store/test, one module for each file.

// Some of these tests are for Linux or for Unix alone, and what only they use is then not used elsewhere.
#![cfg_attr(not(target_os = "linux"), allow(dead_code, unused_imports))]

#[macro_use]
#[path = "../conformance/mod.rs"]
mod conformance;

mod admission_event_sync;
mod admission_retry_store;
mod admission_retry_vectors;
mod artifact_index;
mod artifact_publication;
mod binary_artifacts;
mod claim_store;
mod continuation_locator;
mod coordinator_store;
mod damaged_files;
mod document_store_batching;
mod document_store_cas;
mod document_store_commit_outcome;
mod document_store_errors;
mod document_store_multiprocess;
mod durable_inbox_conformance;
mod durable_journal;
mod effect_outbox_conformance;
mod effect_outbox_kill;
mod event_observation;
mod event_range;
mod experiment_store;
mod experiments;
mod feedback_binding_store;
mod feedback_dispatch;
mod feedback_lane_store;
mod hook_interpreter;
mod hook_journal;
mod hook_pinned_extension;
mod hook_trust_store;
mod inboxes;
mod intake_journal_conformance;
mod intake_payloads;
mod journal_sync;
mod jsonl_log;
mod lease_store;
mod media_store;
mod memory_held;
mod memory_usage;
mod old_store;
mod plan_store;
mod private_listing_408;
mod private_observation;
mod protected_event_store;
mod protected_execution_store;
mod protected_fixture;
mod protected_history;
mod protected_payloads;
mod protected_read_cache;
mod protected_replay_batch;
mod protected_replay_diagnostics;
mod redaction;
mod refusal;
mod run_memo;
mod store_conformance;
mod store_writers;
mod stores;
mod support;
mod tool_telemetry_store;
#[cfg(windows)]
mod tool_telemetry_windows;
mod ui_view_store;
mod usage_ledger_store;
mod user_memory_home;
mod whole_store;
mod workflow_store;
mod workspace_identity;
