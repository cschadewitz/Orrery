//! HTTP, WebSocket and TLS transport, authentication and authorization, the method table, subscriptions.
//!
//! Piece: SERVER. See rust/PORTING.md.

pub mod http;
pub mod methods;
pub mod server;
pub mod subscriptions;

pub use methods::{MethodSources, methods_for};
pub use server::{
    DaemonHandle, DaemonOptions, DashboardLan, ProxySocketOptions, TailnetIngressOptions, dispatch, start_daemon,
};
