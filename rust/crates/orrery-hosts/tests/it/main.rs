//! The hosts with real processes.

#[cfg(unix)]
mod agent_ends_with_process;
mod local_host;
#[cfg(unix)]
mod mcp_server_command;
#[cfg(unix)]
mod secret_delivery;
#[cfg(unix)]
mod secrets;
mod vectors;
#[cfg(target_os = "linux")]
mod workspace_changes;
#[cfg(unix)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code, unused_imports))]
mod workspace_contained;
#[cfg(unix)]
mod workspace_look;
#[cfg(unix)]
mod workspace_read;
