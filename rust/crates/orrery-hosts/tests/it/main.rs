//! The hosts with real processes.

mod local_host;
#[cfg(unix)]
mod mcp_server_command;
#[cfg(unix)]
mod secret_delivery;
#[cfg(unix)]
mod secrets;
mod vectors;
