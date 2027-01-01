//! The server over real sockets, as `packages/daemon/test` drives the TypeScript one.

mod activations;
mod admission_execution_projection;
mod admission_execution_routes;
mod asking_agent;
mod auth_device_fence;
mod change_feeds;
mod close_settlement;
mod configuration;
mod connection_identity;
mod container_deployment;
mod continuation_admission_transport;
mod control_methods;
mod coordinator;
mod dashboard;
mod delegation;
mod dry_run_authority;
mod dry_run_methods;
mod eval_trials;
mod evals_methods;
mod evals_suites;
mod execution_renewal;
mod files;
/// The other daemon reads a workspace, which is done only where that is contained.
#[cfg(target_os = "linux")]
mod files_delegated_2543;
#[cfg(target_os = "linux")]
mod files_list_2544;
/// Files of a workspace are served, so they are read where that is possible.
#[cfg(target_os = "linux")]
mod files_permission_2539;
// Its contained reads, which use the rest of it, are Linux's.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod files_workspace_2539;
mod five_agents;
mod guard;
mod harness;
mod hook_operator;
mod host_readings;
mod host_resources_mount;
// The store of trusted hooks opens on Unix alone.
#[cfg(unix)]
mod hooks;
mod ingress;
mod input_revision_restriction;
mod intake_methods;
mod judge_status;
mod legacy;
mod link_proof;
mod live_input_integration;
mod live_input_notifications;
mod mcp_host_resources;
mod mcp_operator_boundary_projection;
mod memory;
mod memory_mounting;
mod mobile;
mod moves;
mod operator_integration_discovery;
mod operator_mutation_composition;
mod operator_sessions;
mod peer_bridge;
mod peers;
mod peers_five_agents;
mod peers_two_clients_2368;
mod phone;
mod plan_changed;
mod plan_methods;
mod plan_scope;
mod pools;
mod protected_inputs;
mod protocol_window;
mod reads;
mod recovery_methods;
mod revision_production_transport;
mod runtime_drain;
mod runtime_fixture;
mod runtime_integration;
mod runtime_maintenance;
mod runtime_maintenance_renewal;
mod runtime_work;
mod save_judged_rule;
mod secrets;
/// The throwaway sshd of the Codex suites, which also look through every process. Nothing here does.
#[cfg(target_os = "linux")]
#[allow(dead_code)]
#[path = "../../../orrery-daemon/tests/codex/sshd.rs"]
mod sshd;
// Its `ssh` is a script.
#[cfg(unix)]
mod secrets_over_ssh;
mod security_artifact_references;
mod security_configuration_boundary;
mod security_deployment;
mod security_harness;
mod security_http;
mod security_sensitive_integration;
mod security_socket;
mod sensitive_release_canaries;
mod server;
mod session_rpc;
mod session_token_boundary_1855;
mod session_tokens_1855;
mod socket;
mod socket_lifecycle;
mod sockets;
mod stores;
mod submission_fixture;
mod submission_wiring;
mod support;
mod transport;
mod transports;
mod triggers_budget;
mod triggers_control;
mod triggers_fixture;
mod triggers_methods;
mod usage_summary;
mod watched_stores;
mod workflow_methods;
mod workspace_app;
mod world;

/// The scripted agent of the coordinator's own tests.
#[allow(dead_code)]
#[path = "../../../orrery-coordinator/tests/coordinator/scripted.rs"]
mod scripted;
