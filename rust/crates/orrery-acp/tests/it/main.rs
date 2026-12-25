//! Sessions with real processes: the agents are the small Node programs in `agents/`, and the
//! repository's scripted agent.

mod common;
mod elicitation;
mod local_servers;
mod mcp_relay;
mod offered_tool_ask;
mod owned_fs;
mod permission_lifetime;
mod session;
mod stable_boundary;
mod stdio_fallback;
