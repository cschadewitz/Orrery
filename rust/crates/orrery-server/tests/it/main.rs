//! The server over real sockets, as `packages/daemon/test` drives the TypeScript one.

mod auth_device_fence;
mod connection_identity;
mod container_deployment;
mod coordinator;
mod dashboard;
mod delegation;
mod harness;
mod ingress;
mod link_proof;
mod mcp_operator_boundary_projection;
mod memory;
mod operator_integration_discovery;
mod operator_sessions;
mod peer_bridge;
mod protocol_window;
mod security_deployment;
mod security_harness;
mod security_http;
mod security_socket;
mod server;
mod session_rpc;
mod socket;
mod socket_lifecycle;
mod support;

/// The scripted agent of the coordinator's own tests.
#[allow(dead_code)]
#[path = "../../../orrery-coordinator/tests/coordinator/scripted.rs"]
mod scripted;
