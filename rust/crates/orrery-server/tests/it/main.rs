//! The server over real sockets, as `packages/daemon/test` drives the TypeScript one.

mod auth_device_fence;
mod connection_identity;
mod container_deployment;
mod coordinator;
mod delegation;
mod five_agents;
mod ingress;
mod link_proof;
mod memory;
mod peers;
mod peers_five_agents;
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
