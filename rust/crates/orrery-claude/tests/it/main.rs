//! The driver against the stand-in `claude` the TypeScript suites use, through the real adapter.

mod adapter;
#[cfg(unix)]
mod attestation;
mod file_checkpoints;
#[cfg(unix)]
mod launch;
mod support;
mod tool_only;
mod windows;
