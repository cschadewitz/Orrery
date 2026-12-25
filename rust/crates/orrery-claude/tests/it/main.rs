//! The driver against the stand-in `claude` the TypeScript suites use, through the real adapter.

mod adapter;
#[cfg(unix)]
mod attestation;
mod audit;
mod file_checkpoints;
#[cfg(unix)]
mod fork;
#[cfg(unix)]
mod launch;
mod questions;
#[cfg(unix)]
mod resume;
#[cfg(unix)]
mod secrets;
#[cfg(unix)]
mod session;
#[cfg(unix)]
mod stand;
mod support;
mod telemetry;
mod tool_only;
mod windows;
