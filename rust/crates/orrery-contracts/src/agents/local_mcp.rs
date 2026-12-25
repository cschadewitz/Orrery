//! The MCP servers Orrery answers itself, in its own process (#1398), as every session route sees
//! them. The relay that serves them over ACP is `orrery-mcp`'s; the Codex app-server route gives
//! their tools to Codex as dynamic tools, and the Claude Agent SDK route as an in-process server.
//!
//! Piece: CODEX, from packages/agents/src/mcp-relay.ts.

use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{AbortSignal, JsonObject, Result};
use serde::Serialize;
use serde_json::Value;

/// One tool a local server offers, as `tools/list` describes it.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalMcpTool {
    pub name: String,
    pub description: String,
    pub input_schema: JsonObject,
}

/// One part of a tool's answer: text only.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum LocalMcpContent {
    Text { text: String },
}

impl LocalMcpContent {
    pub fn text(&self) -> &str {
        let LocalMcpContent::Text { text } = self;
        text
    }
}

/// What a local tool answers: MCP `tools/call` result content.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalMcpToolResult {
    pub content: Vec<LocalMcpContent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_error: Option<bool>,
}

impl LocalMcpToolResult {
    /// An answer of one text part.
    pub fn text(text: impl Into<String>) -> Self {
        LocalMcpToolResult {
            content: vec![LocalMcpContent::Text { text: text.into() }],
            is_error: None,
        }
    }

    /// A failure the agent is told of, of one text part.
    pub fn error(text: impl Into<String>) -> Self {
        LocalMcpToolResult {
            is_error: Some(true),
            ..Self::text(text)
        }
    }
}

/// `serverInfo` of the server's MCP handshake.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct LocalMcpServerInfo {
    pub name: String,
    pub version: String,
}

/// What a route knows of one call.
#[derive(Clone, Default)]
pub struct LocalMcpCallContext {
    /// The session's turn the call belongs to, when the session said.
    pub turn_id: Option<String>,
    /// A tool that writes calls this at its last check before the write lands (under the store's
    /// lock): it fails if the request has already ended, and otherwise binds the relay to wait for
    /// the call and report what it did, even if the request's deadline or turn ends while the write
    /// finishes. So the agent is never told a call failed whose write landed, and a call that ended
    /// first writes nothing.
    pub committing: Option<Rc<dyn Fn() -> Result<()>>>,
    /// The agent's own id for this tool call, where the route has one (Codex's `callId`, the
    /// Claude Agent SDK's tool use id). The relay does not pass one on.
    pub tool_call_id: Option<String>,
}

/// A server Orrery answers itself, in its own process (#1398).
#[async_trait(?Send)]
pub trait LocalMcpServer {
    fn name(&self) -> &str;
    fn server_info(&self) -> &LocalMcpServerInfo;
    fn instructions(&self) -> Option<&str> {
        None
    }
    fn tools(&self) -> &[LocalMcpTool];
    /// How long one request may take, from its arrival. Default: the route's own limit.
    fn timeout_ms(&self) -> Option<u64> {
        None
    }

    /// Answers one call of one of `tools`. `signal` aborts when the request ends for any reason.
    async fn call(
        &self,
        tool: &str,
        args: Value,
        signal: AbortSignal,
        context: LocalMcpCallContext,
    ) -> Result<LocalMcpToolResult>;

    /// Whether `stdio_fallback` is there to ask.
    fn has_stdio_fallback(&self) -> bool {
        false
    }

    /// For an agent that cannot take this server over ACP (no MCP over ACP): the stdio MCP server
    /// to give it in `session/new` instead (#1855, `orrery mcp --toolset <name>`), or none. Asked
    /// once, at the open, only for such an agent. Its environment may hold a session token: the
    /// session redacts every value of it from what it records.
    async fn stdio_fallback(&self) -> Result<Option<Rc<dyn LocalMcpStdioFallback>>> {
        Ok(None)
    }
}

/// A stdio MCP server standing in for a local server an agent cannot take over ACP (#1855).
#[async_trait(?Send)]
pub trait LocalMcpStdioFallback {
    fn command(&self) -> &str;
    fn args(&self) -> &[String];
    fn env(&self) -> &IndexMap<String, String>;

    /// Whether the stand-in looks ready: a call authenticated with its credential listed the tools
    /// at Orrery, now or within `timeout_ms`. That is evidence that something holding the
    /// credential reached the expected endpoint, not that the stand-in itself made the call. A
    /// session says it serves the server only once this is true. By default never ready, so never
    /// said to be served.
    async fn served(&self, timeout_ms: u64) -> Result<bool> {
        let _ = timeout_ms;
        Ok(false)
    }

    /// This fallback will not be served (the session's setup failed or was cancelled, or no ready
    /// listing came): whatever credential `env` holds is revoked. Idempotent.
    fn release(&self) {}
}
