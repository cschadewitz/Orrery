//! An agent's session over the Agent Client Protocol: the agent runs as a process on a host and speaks
//! JSON-RPC on its stdio.
//!
//! From packages/agents/src/acp-session.ts. What a session is opened with, and what it tells its caller,
//! is in `orrery_contracts::agents`.

mod asks;
mod files;
mod mcp;
mod session;
mod start;
mod state;

use std::rc::Rc;

use orrery_base::{Result, finish};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};

pub use asks::offered_tool_ask;

/// Starts an agent and opens one ACP session with it. The open goes on to its end, and cleans up after a
/// failure, whether or not anybody waits.
pub async fn open_acp_session(options: OpenSessionOptions) -> Result<Rc<dyn AgentSession>> {
    finish(start::open(options)).await
}
