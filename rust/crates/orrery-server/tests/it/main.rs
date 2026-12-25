//! The server over real sockets, as `packages/daemon/test` drives the TypeScript one.

mod activations;
mod auth_device_fence;
mod configuration;
mod connection_identity;
mod container_deployment;
mod coordinator;
mod dashboard;
mod delegation;
mod guard;
mod harness;
mod ingress;
mod intake_methods;
mod legacy;
mod link_proof;
mod memory;
mod moves;
mod operator_sessions;
mod peer_bridge;
mod plan_changed;
mod plan_scope;
mod pools;
mod protocol_window;
mod reads;
mod save_judged_rule;
mod secrets;
mod security_configuration_boundary;
mod security_deployment;
mod security_harness;
mod security_http;
mod security_socket;
mod server;
mod session_rpc;
mod socket;
mod socket_lifecycle;
mod sockets;
mod stores;
mod support;
mod triggers_budget;
mod triggers_control;
mod triggers_fixture;
mod triggers_methods;
mod workflow_methods;
mod world;

/// The scripted agent of the coordinator's own tests.
#[allow(dead_code)]
#[path = "../../../orrery-coordinator/tests/coordinator/scripted.rs"]
mod scripted;
