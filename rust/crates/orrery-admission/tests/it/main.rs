//! Admissions, checkpoints, continuations, revisions and configuration generations, one module for each
//! suite.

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
mod skills;
