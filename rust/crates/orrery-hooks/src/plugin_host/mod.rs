//! JavaScript plugins (`config.plugins`) beside the Rust daemon: one Node process loads them all, and this
//! is the daemon's side of it. packages/cli/src/plugin-host.ts is the other half, and its module comment
//! describes the messages.
//!
//! The host's death is never a plugin's consent: every waiting and later call fails, so a gate counts as
//! failed, which is closed. The host is not started again, because what plugins held in memory is lost.

mod agent_host;
mod byte_writes;
mod client;
mod error;
mod executor;
mod frames;
mod human_input;
mod lifecycle;
mod process;
pub mod registered;
mod signals;
mod step_calls;
mod streams;
mod workspace_provider;
mod workspace_reads;

pub use agent_host::PluginAgentHost;
pub use client::{Answer, CallHandler, HostCall, NotifyHandler, PluginHost, PluginHostProgram};
pub use error::PluginError;
pub use executor::PluginExecutor;
pub use human_input::PluginHumanInput;
pub use lifecycle::register_lifecycle;
pub use registered::Registered;
pub use signals::{PluginSignalExtractor, signal_extractor};
pub use step_calls::StepCalls;
pub use streams::{HostStreamReader, HostStreamWriter};
pub use workspace_provider::PluginWorkspaceProvider;
