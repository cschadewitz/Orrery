//! Orrery-run MCP servers on the Claude Agent SDK route (#1125), served to Claude as in-process SDK
//! MCP servers (`type: "sdk"`, so Claude sees `mcpServer.source: "sdk"`).
//!
//! Claude is given only each server's name. Every request it makes goes to Orrery's MCP relay (the
//! same one the ACP route uses) through `McpRelay::serve`, with the same checks: the relay starts
//! the real server on Orrery's side, with its secrets and the session's withheld environment, only
//! for a request `authorize` allows; every request has its deadline; a tool call is decided again
//! at the handoff to the server. What reaches Claude for a refusal or a failure is the relay's code
//! and bounded message. A server's answer passes `redact` before it leaves Orrery, so a secret
//! value the session read (a server's own credential included) never reaches Claude's context or
//! its saved transcript, even when the server echoes it.
//!
//! The in-process server speaks the MCP version Claude Code connects with (`initialize` is answered
//! in the adapter, from the configured name, with tools only), and relays `tools/list` and
//! `tools/call`: the same requests the relay serves over ACP. Claude names the tool use each call
//! belongs to in `_meta["claudecode/toolUseId"]`, which is passed on so the call can be tied to the
//! permission decision Claude asked Orrery for.

use std::collections::HashSet;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{AbortSignal, ErrorCode, OrreryError, Result, json};
use orrery_contracts::acp::RequestError;
use orrery_contracts::agents::{McpRelay, McpRelayContext, McpRelayOperation};
use orrery_js::{regexp, string};
use serde_json::Value;

use crate::adapter::{McpError, SdkMcpServer, SdkMcpTools};

/// Claude's tool-use key in an MCP request's `_meta`.
const TOOL_USE_META: &str = "claudecode/toolUseId";

/// A server name Claude can carry in a tool name (`mcp__<name>__<tool>`) without ambiguity: `__`
/// would make the split between server and tool a guess.
fn unambiguous(name: &str) -> bool {
    regexp!("^[A-Za-z0-9-]+(?:_[A-Za-z0-9-]+)*$").test(name) && string::len(name) <= 64
}

/// Refuse, before anything starts, server names this route cannot serve unambiguously.
pub fn check_claude_sdk_mcp_servers<'a>(agent_id: &str, names: impl IntoIterator<Item = &'a str>) -> Result<()> {
    let mut seen = HashSet::new();
    for name in names {
        let refuse = |code: ErrorCode, message: String| {
            Err(OrreryError::new(code, message).with_details(json!({ "agentId": agent_id, "server": name })))
        };
        if !unambiguous(name) {
            return refuse(
                ErrorCode::NotSupported,
                format!(
                    "agent {agent_id} has driver: claude-agent-sdk and an MCP server named \"{name}\"; on this route \
                     a server's name may hold only letters, digits, \"-\" and single \"_\", at most 64, so Claude's \
                     tool names stay unambiguous."
                ),
            );
        }
        // Orrery's own tools are served under this name on this route (#1142, `orrery_tools`).
        if name == "orrery" {
            return refuse(
                ErrorCode::ConfigInvalid,
                format!(
                    "agent {agent_id} has driver: claude-agent-sdk and an MCP server named \"orrery\", the name \
                     Orrery's own tools are served under on this route. Rename that server."
                ),
            );
        }
        if !seen.insert(name) {
            return refuse(
                ErrorCode::ConfigInvalid,
                format!("agent {agent_id} has two MCP servers named \"{name}\""),
            );
        }
    }
    Ok(())
}

/// Applied to every answer and error detail before it reaches Claude.
pub type Redact = Rc<dyn Fn(Value) -> Value>;

/// Claude's view of the session's servers: one in-process SDK server per name, relayed.
pub fn claude_sdk_mcp_servers<'a>(
    relay: &Rc<dyn McpRelay>,
    names: impl IntoIterator<Item = &'a str>,
    redact: &Redact,
) -> IndexMap<String, SdkMcpServer> {
    names
        .into_iter()
        .map(|name| {
            let tools = Relayed {
                relay: relay.clone(),
                server: name.to_owned(),
                redact: redact.clone(),
            };
            let server = SdkMcpServer {
                name: name.to_owned(),
                version: "0".to_owned(),
                instructions: None,
                tools: Rc::new(tools),
            };
            (name.to_owned(), server)
        })
        .collect()
}

struct Relayed {
    relay: Rc<dyn McpRelay>,
    server: String,
    redact: Redact,
}

impl Relayed {
    async fn serve(
        &self,
        method: &str,
        params: Option<Value>,
        signal: AbortSignal,
        tool_use_id: Option<String>,
    ) -> Result<Value, McpError> {
        let op = McpRelayOperation {
            method: method.to_owned(),
            params: params.and_then(|p| match p {
                Value::Object(params) => Some(params),
                _ => None,
            }),
            signal,
        };
        match self.relay.serve(&self.server, op, McpRelayContext { tool_use_id }).await {
            Ok(result) => Ok((self.redact)(result.into())),
            Err(error) => Err(match error.downcast_ref::<RequestError>() {
                Some(e) => McpError {
                    code: e.code,
                    message: match (self.redact)(e.message.clone().into()) {
                        Value::String(message) => message,
                        _ => String::new(),
                    },
                    data: e.data.clone().map(|data| (self.redact)(data)),
                },
                None => McpError {
                    code: -32603,
                    message: "the request failed".to_owned(),
                    data: None,
                },
            }),
        }
    }
}

#[async_trait(?Send)]
impl SdkMcpTools for Relayed {
    async fn list(&self, params: Option<Value>, signal: AbortSignal) -> Result<Value, McpError> {
        self.serve("tools/list", params, signal, None).await
    }

    async fn call(&self, mut params: Value, signal: AbortSignal) -> Result<Value, McpError> {
        // Claude's own key is for Orrery, not for the server.
        let tool_use_id = params
            .get_mut("_meta")
            .and_then(Value::as_object_mut)
            .and_then(|meta| meta.shift_remove(TOOL_USE_META));
        let tool_use_id = tool_use_id.and_then(|id| id.as_str().map(str::to_owned));
        self.serve("tools/call", Some(params), signal, tool_use_id).await
    }
}
