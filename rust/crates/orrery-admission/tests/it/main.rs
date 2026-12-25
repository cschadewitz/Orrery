//! Admissions, checkpoints, continuations, revisions and configuration generations, one module for each
//! suite.

// Some of these tests are for Linux or for Unix alone, and what only they use is then not used elsewhere.
#![cfg_attr(not(target_os = "linux"), allow(dead_code, unused_imports))]

mod support;

mod admission_accepted_evidence;
mod admission_execution;
mod admission_retry;
mod admission_retry_catalog_contention;
mod admission_retry_direct;
mod admission_retry_expired;
mod admission_retry_fresh_validation;
mod admission_retry_multiprocess;
mod capabilities;
mod checkpoint_admission;
mod checkpoint_attempt_e2e;
mod checkpoint_children;
mod checkpoint_vars;
mod config_generation_integration;
mod configuration_generation;
mod continuation_admission;
mod preflight;
mod recovery_preview;
mod revision_input;
mod revision_input_journal;
mod revision_pending_boundary;
mod revision_receipt_recovery;
mod revision_runtime;
mod revision_runtime_retry;
mod skills;
