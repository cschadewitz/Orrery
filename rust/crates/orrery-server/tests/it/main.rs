//! The server over real sockets, as `packages/daemon/test` drives the TypeScript one.

mod coordinator;
mod delegation;
mod ingress;
mod intake_methods;
mod link_proof;
mod peer_bridge;
mod server;
mod session_rpc;
mod socket;
mod support;
mod triggers_budget;
mod triggers_control;
mod triggers_fixture;
mod triggers_methods;
