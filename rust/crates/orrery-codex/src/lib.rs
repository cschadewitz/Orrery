//! The Codex app-server driver.
//!
//! Piece: CODEX. See rust/PORTING.md.

pub mod codex_app_server;
pub mod codex_app_server_account;
pub mod codex_app_server_asks;
pub mod codex_app_server_client;
pub mod codex_app_server_config;
pub mod codex_app_server_live_controls;
pub mod codex_app_server_mcp;
pub mod codex_app_server_orrery_tools;
pub mod codex_app_server_questions;
pub mod codex_app_server_remote;
pub mod codex_app_server_session;
pub mod codex_protocol;

mod json;
mod start;

#[cfg(test)]
mod codex_config_fixture;
#[cfg(test)]
mod codex_session_fixture;
#[cfg(all(test, target_os = "linux"))]
mod codex_ssh_fixture;

pub use orrery_guards::codex_image;
