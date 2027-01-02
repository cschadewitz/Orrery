//! Delegation against recorded TypeScript answers and a scripted remote daemon.

// Some of these tests are for Linux or for Unix alone, and what only they use is then not used elsewhere.
#![cfg_attr(not(target_os = "linux"), allow(dead_code, unused_imports))]

mod cleanup;
mod codex_app_server_driver_1154;
mod enrollment;
mod factory;
// No credential is issued by an enrollment on Windows: durable_enrollment().
#[cfg(unix)]
mod links;
mod member;
mod peer_bridge;
mod peer_bridge_remote;
mod purposes;
mod receipts;
mod records;
mod remotes_config;
mod remotes_model;
mod session;
mod session_admission;
mod session_collaboration;
mod session_files;
mod session_protected;
mod worker;
