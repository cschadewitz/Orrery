//! Orrery's project memory tools (`orrery-memory`: `memory_search` #1398, marks and proposals #1401) on
//! the routes that answer Orrery's own tools in its process instead of over the ACP relay (#1815): the
//! Claude Agent SDK's `orrery` server and Codex app-server's `orrery` dynamic tools. The server is the
//! engine's, the same one the relay serves; this is what the two routes share:
//!
//! - [`in_process_memory_server`]: the server a session is given, holding only Orrery's memory tools.
//! - The policy decides a call as `orrery-memory: <tool>`, the owner's opt-in standing in for its
//!   default only (`decide_peer_tool_call` with that server), so one rule covers every route. What a
//!   refused agent is told ([`memory_tool_policy_refusal`]) never reads like a search that found nothing.
//! - An allowed call is answered by `call_local_mcp_tool`, as on the relay: bounded by the turn and the
//!   server's deadline, a failure is a tool error, and a write that lands is always told as landed.
//!
//! From packages/agents/src/memory-tools-in-process.ts.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Result};
use orrery_contracts::agents::{
    LocalMcpCallContext, LocalMcpServer, LocalMcpServerInfo, LocalMcpTool, LocalMcpToolResult,
};
use orrery_guards::memory_tool_names::{ORRERY_MEMORY_SERVER, is_orrery_memory_tool};
use orrery_guards::peer_tool_policy::PeerToolPolicyRefusal;
use serde_json::Value;

/// `MEMORY_TOOL_POLICY_REFUSALS`: what the agent is told for each refusal, fixed texts, the same on both
/// in-process routes.
pub fn memory_tool_policy_refusal(refusal: PeerToolPolicyRefusal) -> &'static str {
    match refusal {
        PeerToolPolicyRefusal::NoTurn => {
            "Orrery answers its memory tools only during a live turn; nothing was searched or kept."
        }
        PeerToolPolicyRefusal::Failed => "Orrery could not decide this memory tool call; nothing was searched or kept.",
        PeerToolPolicyRefusal::Denied | PeerToolPolicyRefusal::Protected => {
            "Orrery's permission policy denies this memory tool call; nothing was searched or kept."
        }
        PeerToolPolicyRefusal::Declined => "The person declined this memory tool call; nothing was searched or kept.",
        PeerToolPolicyRefusal::NoAnswerer => {
            "Orrery's permission policy asks a person about this memory tool call, and nobody can answer in this \
             run; nothing was searched or kept."
        }
        PeerToolPolicyRefusal::Unanswered => {
            "Nobody answered Orrery's ask about this memory tool call; nothing was searched or kept."
        }
        PeerToolPolicyRefusal::Changed => {
            "Orrery's permission policy denies this memory tool call now; nothing was searched or kept."
        }
    }
}

/// A server of the engine's with only some of its tools.
struct OnlyMemoryTools {
    server: Rc<dyn LocalMcpServer>,
    tools: Vec<LocalMcpTool>,
}

#[async_trait(?Send)]
impl LocalMcpServer for OnlyMemoryTools {
    fn name(&self) -> &str {
        self.server.name()
    }

    fn server_info(&self) -> &LocalMcpServerInfo {
        self.server.server_info()
    }

    fn instructions(&self) -> Option<&str> {
        self.server.instructions()
    }

    fn tools(&self) -> &[LocalMcpTool] {
        &self.tools
    }

    fn timeout_ms(&self) -> Option<u64> {
        self.server.timeout_ms()
    }

    async fn call(
        &self,
        tool: &str,
        args: Value,
        signal: AbortSignal,
        context: LocalMcpCallContext,
    ) -> Result<LocalMcpToolResult> {
        self.server.call(tool, args, signal, context).await
    }
}

/// The memory server among a session's local servers, with only Orrery's own memory tools, or `None`
/// when it has none. As on the relay, a server the agent configures under the same name (`configured`)
/// keeps it, and Orrery's is left out: one rule or record never stands for both.
pub fn in_process_memory_server<'a>(
    servers: &[Rc<dyn LocalMcpServer>],
    configured: impl IntoIterator<Item = &'a str>,
) -> Option<Rc<dyn LocalMcpServer>> {
    if configured.into_iter().any(|name| name == ORRERY_MEMORY_SERVER) {
        return None;
    }
    let server = servers.iter().find(|server| server.name() == ORRERY_MEMORY_SERVER)?;
    let memory_tool = |tool: &&LocalMcpTool| is_orrery_memory_tool(ORRERY_MEMORY_SERVER, &tool.name);
    let tools: Vec<LocalMcpTool> = server.tools().iter().filter(memory_tool).cloned().collect();
    if tools.is_empty() {
        return None;
    }
    let server = server.clone();
    Some(Rc::new(OnlyMemoryTools { server, tools }))
}
