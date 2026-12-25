//! The server over real sockets, as `packages/daemon/test` drives the TypeScript one.

mod asking_agent;
mod auth_device_fence;
mod close_settlement;
mod connection_identity;
mod container_deployment;
mod coordinator;
mod dashboard;
mod delegation;
mod execution_renewal;
mod harness;
mod ingress;
mod intake_methods;
mod link_proof;
mod live_input_integration;
mod memory;
mod operator_sessions;
mod peer_bridge;
mod plan_changed;
mod plan_scope;
mod protected_inputs;
mod protocol_window;
mod runtime_integration;
mod save_judged_rule;
mod security_deployment;
mod security_harness;
mod security_http;
mod security_socket;
mod server;
mod session_rpc;
mod socket;
mod socket_lifecycle;
mod submission_fixture;
mod submission_wiring;
mod support;
mod triggers_budget;
mod triggers_control;
mod triggers_fixture;
mod triggers_methods;

/// The scripted agent of the coordinator's own tests.
#[allow(dead_code)]
#[path = "../../../orrery-coordinator/tests/coordinator/scripted.rs"]
mod scripted;
