//! The Codex app-server driver against the real pinned Codex and the model stand-in.
//!
//! From the codex-app-server-*-real-*.test.ts suites of packages/cli/test and packages/agents/test, and
//! the evidence suites of #1165. [`adapter`] has the suites of the other route, the Codex ACP adapter.

mod callbacks;
mod support;

mod account;
#[cfg(unix)]
mod adapter;
mod apps;
mod asks;
mod client;
mod command;
mod config;
mod exec_gate;
mod factory;
mod fork;
mod hook;
#[cfg(unix)]
mod image;
mod installed_evidence;
mod mcp;
mod orrery_tools;
mod questions;
mod recovery;
mod review;
#[cfg(target_os = "linux")]
mod sandbox_leftovers;
#[cfg(target_os = "linux")]
mod secrets_ssh;
mod session;
#[cfg(target_os = "linux")]
mod ssh;
#[cfg(target_os = "linux")]
mod sshd;
mod subagents;
mod untrusted;
mod wire;
