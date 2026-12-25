//! The server over real sockets, as `packages/daemon/test` drives the TypeScript one.

mod coordinator;
mod delegation;
// The store of trusted hooks opens on Unix alone.
#[cfg(unix)]
mod hooks;
mod ingress;
mod link_proof;
mod server;
mod session_rpc;
mod socket;
mod support;
