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

use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_js::{regexp, string};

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
