//! The server over real sockets, as `packages/daemon/test` drives the TypeScript one.

mod auth_device_fence;
mod connection_identity;
mod container_deployment;
mod coordinator;
mod dashboard;
mod delegation;
mod five_agents;
mod harness;
mod host_readings;
mod host_resources_mount;
mod ingress;
mod intake_methods;
mod link_proof;
mod mcp_operator_boundary_projection;
mod memory;
mod memory_mounting;
mod mobile;
mod operator_integration_discovery;
mod operator_sessions;
mod peer_bridge;
mod peers;
mod peers_five_agents;
mod phone;
mod plan_changed;
mod plan_methods;
mod plan_scope;
mod protected_inputs;
mod protocol_window;
mod save_judged_rule;
mod security_deployment;
mod security_harness;
mod security_http;
mod security_socket;
mod server;
mod session_rpc;
mod socket;
mod socket_lifecycle;
mod support;
mod triggers_budget;
mod triggers_control;
mod triggers_fixture;
mod triggers_methods;

/// The scripted agent of the coordinator's own tests.
#[allow(dead_code)]
#[path = "../../../orrery-coordinator/tests/coordinator/scripted.rs"]
mod scripted;
