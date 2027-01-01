//! Sessions with real processes, whose agents are the small Node programs in `agents/`, and with the
//! scripted agent of `orrery-testkit`.

mod ask_agent;
mod claude_mode;
mod codex_app_server_driver_1154;
mod codex_session_title;
mod common;
mod context_recovery;
mod elicitation;
mod handshake;
mod judged;
mod live_input;
mod local_servers;
mod mcp_relay;
mod offered_tool_ask;
mod owned_fs;
mod peer_tool_permissions_376;
mod permission_lifetime;
mod probing;
mod providers;
mod scripted_agent;
#[cfg(unix)]
mod secrets;
mod secrets_336;
mod session;
mod stable_boundary;
mod stdio_fallback;
mod tool_only;
mod turn_limit_2671;
mod unchecked_answers;
