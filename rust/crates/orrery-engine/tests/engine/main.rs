//! Tests that need an orchestrator.

mod agent_reports;
mod artifact_parsing;
mod artifact_present;
mod artifact_watcher;
mod builtin_node_validation;
mod builtin_node_validation_runtime;
mod capability_sessions;
mod claude_audit_trail;
#[cfg(unix)]
mod claude_sdk;
#[cfg(unix)]
mod claude_sdk_fork;
#[cfg(unix)]
mod claude_sdk_subagents;
mod code_review_step;
mod containers;
mod continuation;
mod custom_node_validation;
mod decision_agent;
mod delegation_id;
mod evals_from_run;
mod file_restore_runs;
mod fork;
mod generations;
mod harness;
mod launch_selection_validation;
mod memory;
mod model_selection;
mod node_policy;
mod owned_root_host;
mod preflight;
mod reads;
mod run_lease;
mod run_overrides;
mod sdlc;
mod sensitive_release_canaries;
mod sensitive_turn;
mod session_callbacks;
mod session_slots;
mod sessions;
mod start;
mod step_caps;
mod support;
mod typed_output;
mod typed_output_claude_sdk;
mod usage_hold;
mod workflow_inputs;
