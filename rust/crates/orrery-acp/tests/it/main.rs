//! Sessions with real processes, whose agents are the small Node programs in `agents/`, and with the
//! scripted agent of `orrery-testkit`.

mod ask_agent;
mod claude_mode;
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
mod permission_lifetime;
mod probing;
mod providers;
mod scripted_agent;
mod session;
mod stable_boundary;
mod stdio_fallback;
mod tool_only;
