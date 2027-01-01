//! The driver against the stand-in `claude` the TypeScript suites use, through the real adapter. The stand-in
//! is a shell script, so what needs it runs on Unix.

#[cfg(unix)]
mod adapter;
#[cfg(unix)]
mod attestation;
mod audit;
#[cfg(unix)]
mod caps;
#[cfg(unix)]
mod daemon_exit;
mod file_checkpoints;
#[cfg(unix)]
mod fork;
mod host_grants;
#[cfg(unix)]
mod judge;
#[cfg(unix)]
mod judge_mcp;
#[cfg(unix)]
mod judged_read;
#[cfg(unix)]
mod judging;
#[cfg(unix)]
mod launch;
#[cfg(target_os = "linux")]
mod launches;
mod live_controls;
#[cfg(unix)]
mod live_steer;
#[cfg(unix)]
mod mcp;
#[cfg(unix)]
mod mcp_forms;
mod memory_tools_in_process;
#[cfg(unix)]
mod orrery_read;
#[cfg(unix)]
mod permissions;
#[cfg(unix)]
mod pre_tool_use;
#[cfg(unix)]
mod prewarm;
mod questions;
#[cfg(unix)]
mod refusal_fallback;
#[cfg(target_os = "linux")]
mod remote;
#[cfg(unix)]
mod resume;
#[cfg(unix)]
mod sandbox;
#[cfg(unix)]
mod secrets;
#[cfg(unix)]
mod session;
#[cfg(target_os = "linux")]
mod ssh_native;
#[cfg(unix)]
mod stand;
#[cfg(unix)]
mod step_tools;
#[cfg(unix)]
mod subagents;
mod support;
mod telemetry;
#[cfg(unix)]
mod tool_hooks;
mod tool_only;
#[cfg(unix)]
mod typed_result;
mod usage;
mod windows;
