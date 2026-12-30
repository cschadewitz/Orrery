//! Operator control: admission, retries, submissions, maintenance and the daemon side of hooks and the judge.
//!
//! Piece: ADMISSION. See rust/PORTING.md.

/// Types from this crate's Zod schemas: rust/schema-export/README.md.
#[rustfmt::skip]
#[allow(clippy::large_enum_variant, clippy::doc_lazy_continuation)]
pub mod generated;
pub mod admission_retry;
pub mod admit_field;
pub mod continuation_admission;
pub mod control;
pub mod evals;
pub mod execution_runtime;
mod faults;
pub mod hooks_model;
pub mod judge_agents;
pub mod judge_budget;
pub mod judge_status;
pub mod live_input_authority;
pub mod live_input_notifications;
pub mod live_target;
pub mod maintenance;
pub mod operator_commands;
pub mod operator_mutations;
pub mod operator_sessions;
pub mod plain_rule_judge;
mod plain_rule_judge_session;
pub mod plan_control;
pub mod principals;
pub mod reads;
pub mod request_submission;
pub mod revision_input;
pub mod runtime_activity;
