//! From packages/agents/src/acp-session.ts.

use std::rc::Rc;

use orrery_base::Result;
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};

/// Starts an agent and opens one ACP session with it.
pub async fn open_acp_session(options: OpenSessionOptions) -> Result<Rc<dyn AgentSession>> {
    let _ = options;
    todo!("ACP: open_acp_session")
}
