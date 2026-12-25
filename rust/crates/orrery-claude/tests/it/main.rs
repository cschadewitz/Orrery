//! The driver against the stand-in `claude` the TypeScript suites use, through the real adapter.

mod adapter;
#[cfg(unix)]
mod attestation;
mod audit;
mod file_checkpoints;
#[cfg(unix)]
mod launch;
mod questions;
#[cfg(unix)]
mod secrets;
mod support;
mod telemetry;
mod tool_only;
mod windows;
