//! JavaScript plugins (`config.plugins`) beside the Rust daemon: one Node process loads them all, and this
//! is the daemon's side of it. packages/cli/src/plugin-host.ts is the other half, and its module comment
//! describes the messages.
//!
//! The host's death is never a plugin's consent: every waiting and later call fails, so a gate counts as
//! failed, which is closed. The host is not started again, because what plugins held in memory is lost.

mod client;
mod error;
mod frames;
mod process;
pub mod registered;

pub use client::{
    Answer, CallHandler, HostCall, HostStreamReader, HostStreamWriter, NotifyHandler, PluginHost, PluginHostProgram,
};
pub use error::PluginError;
pub use registered::Registered;
