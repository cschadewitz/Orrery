//! The driver against the stand-in `claude` the TypeScript suites use, through the real adapter.

mod adapter;
#[cfg(unix)]
mod attestation;
mod audit;
#[cfg(unix)]
mod caps;
mod file_checkpoints;
#[cfg(unix)]
mod fork;
#[cfg(unix)]
mod launch;
mod live_controls;
#[cfg(unix)]
mod live_steer;
mod questions;
#[cfg(unix)]
mod resume;
#[cfg(unix)]
mod secrets;
#[cfg(unix)]
mod session;
#[cfg(unix)]
mod stand;
#[cfg(unix)]
mod subagents;
mod support;
mod telemetry;
mod tool_only;
#[cfg(unix)]
mod typed_result;
mod usage;
mod windows;
