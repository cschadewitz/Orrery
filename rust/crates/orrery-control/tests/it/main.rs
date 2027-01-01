//! The daemon's side of run control, one module for each suite.

// Some of these tests are for Linux or for Unix alone, and what only they use is then not used elsewhere.
#![cfg_attr(not(target_os = "linux"), allow(dead_code, unused_imports))]

mod support;

mod acp_command_conformance_506;
mod admit_field;
mod continuation_admission_runtime;
mod continuation_admission_transport;
mod control_methods;
mod evals_document;
mod execution_resume_authority;
mod execution_runtime;
mod input_readiness;
mod input_revision_restriction;
mod live_input_authority;
mod live_input_notifications;
mod live_session_1144;
mod live_session_1181;
mod maintenance;
mod operator_answer_question_1133;
mod operator_commands;
mod operator_mutation_authority;
mod operator_mutation_composition;
mod operator_mutation_receipts;
mod recovery_methods;
mod recovery_safe_failures_357;
mod revision_execution_authority;
mod revision_input;
mod runtime_activity;
