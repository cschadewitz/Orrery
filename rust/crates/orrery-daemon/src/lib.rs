//! The `orrery-daemon` program: bootstrap, composition and `serve`.
//!
//! Piece: LEAD. See rust/PORTING.md.

pub mod admissions;
pub mod args;
pub mod bootstrap;
pub mod claude_sdk_fallback_offer;
pub mod closed_first_run_inspection;
pub mod codex_app_server_factory;
pub mod config_file;
pub mod continuation_recovery;
pub mod coordinator;
pub mod dashboard;
pub mod desktop_carryover;
pub mod desktop_sqlite_switch;
pub mod evals;
pub mod first_run_recovery;
pub mod hook_daemon_records;
pub mod hook_dispatch_serve;
pub mod hook_mcp_serve;
pub mod hook_trust_serve;
pub mod hooks;
pub mod judge;
pub mod launch;
pub mod launcher_watch;
#[cfg(feature = "faults")]
pub mod lock_barrier;
pub mod managed_deployment;
pub mod mcp;
pub mod memory;
pub mod models;
mod operator_reads;
pub mod peers;
pub mod plugins;
pub mod program;
pub mod proxy_socket;
pub mod recovery_log;
pub mod remote_sessions;
mod revisions;
pub mod serve;
pub mod serve_dashboard;
pub mod session_factory;
mod stop_signals;
pub mod store_opening;
pub mod store_privacy;
pub mod tailnet_ingress;
pub mod triggers;
pub mod typed_workspace;
pub mod update_bootstrap;
pub mod update_handoff;
pub mod update_window;
pub mod web_bundle;
pub mod workspaces;
