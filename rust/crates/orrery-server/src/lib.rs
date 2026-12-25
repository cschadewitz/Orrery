//! HTTP, WebSocket and TLS transport, authentication and authorization, the method table, subscriptions.
//!
//! Piece: SERVER. See rust/PORTING.md.

pub mod callers;
mod change_feeds;
pub mod http;
pub mod methods;
pub mod revisions;
pub mod server;
pub mod session_rpc;
pub mod socket;
pub mod subscriptions;
pub mod tailnet_ingress;
mod ws;

pub use methods::{LoggedRuns, MethodSources, TriggerSources, methods_for, peer_bridge};
pub use revisions::RevisionSources;
pub use methods::{
    JudgeKeyCheck, JudgeStatusSource, LoggedRuns, MethodSources, TriggerSources, methods_for, peer_bridge,
};
pub use server::{
    CoordinatorMemorySource, CoordinatorSection, CoordinatorServiceSource, CoordinatorSource, DaemonHandle,
    DaemonOptions, DashboardLan, OperatorSources, PeerPrincipalSource, PeersSource, ProxySocketOptions, RuntimeIdle,
    TailnetIngressOptions, dispatch, start_daemon,
};
pub use session_rpc::SessionRpcOptions;
#[rustfmt::skip]
#[allow(unused_imports, clippy::large_enum_variant, clippy::doc_lazy_continuation, clippy::doc_overindented_list_items)]
pub mod generated;
