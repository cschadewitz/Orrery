//! Orrery's own tools on the Claude Agent SDK route (#1142), served to Claude as one in-process SDK
//! MCP server named `orrery` (`type: "sdk"`, so Claude sees `mcpServer.source: "sdk"`).
//!
//! **`read_file`** (`read`). With the agent's `claudeCode.read: orrery`, Claude's built-in `Read` is
//! taken away (`disallowedTools`) and its name points at this tool (`toolAliases`), so every file
//! Claude reads is read by Orrery, as an ACP agent's `fs/read_text_file` is, with the same checks in
//! the same order:
//!
//! 1. The session must be admitted and the turn live.
//! 2. The path must be absolute and inside the session's directories (the working directory and
//!    `additionalDirectories`), and not one of Orrery's own files (C4-01).
//! 3. Links are followed and the file it reaches must still be inside those directories; the policy
//!    decides both the path as written and the file reached, and the stricter answer stands
//!    (`resolve_owned_fs_target`, `stricter_explanation`).
//! 4. Only an ordinary file is read, bound to the identity the decision saw (`bind_owned_fs`).
//! 5. The policy decides the read as `Read <path>` of kind `read`: an allow reads it; an ask goes to a
//!    person with one-time options only, and the policy is read again after the answer; a deny, or
//!    anything else, refuses it (`authorize_read` in `permission_bridge`).
//! 6. With the engine's recorder, the authorization is recorded durably before the I/O
//!    (`agent.fs.authorized`), and its outcome after (`agent.fs.completed`); a record that cannot be
//!    written refuses the read.
//! 7. In the step that starts the I/O: the policy is read again and must still allow it, the turn must
//!    be the same live one, and the path must still reach the very file bound. The read then checks that
//!    identity again on the open descriptor (`read_bound`).
//! 8. After the read and its record, before anything is returned: the policy is read again, and the turn
//!    and the authorization must still hold; otherwise the read stays recorded as it happened and Claude
//!    gets no contents.
//!
//! Nothing about what a path leads to (a link out of the directories, a directory, a path that cannot be
//! resolved) is told before the read is authorized: such a path is decided as written first, and a
//! caller refused there hears what any refused read hears.
//!
//! The file's text goes to Claude as Claude Code's own `Read` gives it: numbered lines from `offset`
//! (1-based), at most `limit` of them (2000 by default), long lines cut. Nothing in it is redacted, as on
//! the ACP route: what Claude edits has to match the file.
//!
//! Only on Orrery's own machine: on an SSH host (#1130) the files Claude works on are there, and Orrery
//! would read its own instead, so the session is refused (`claude_sdk_orrery_read_refusal`).
//!
//! **`report_deliverable` and `update_plan`** are on every session of this route. Claude tells Orrery
//! through them what the step asked of it, and both show on the step as the run records it:
//!
//! - `report_deliverable` names one of this turn's deliverables (by its name or its path, as the prompt's
//!   deliverables block lists them) once its file is written. Orrery checks that it is one of them and
//!   that the file is there, says so on the step (a notice, `Deliverable reported`), and tells Claude. It
//!   changes nothing: the step still collects and checks every deliverable when the turn ends, as before,
//!   so a report is never taken as a deliverable that is valid.
//! - `update_plan` replaces the step's plan with the entries given, as Claude Code's own `TodoWrite` does
//!   (both become the same `plan` update).
//!
//! Both answer only in a live turn, and neither touches a file or is a call the policy is asked about.
//! Claude's text in them is bounded before it reaches the step.
//!
//! From packages/agents/src/claude-sdk/orrery-tools.ts.

mod read;

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, ErrorCode, LocalBoxFuture, Logger, OrreryError, Result, describe_error, json};
use orrery_codex::codex_app_server_orrery_tools::{
    ORRERY_DELIVERABLE_TOOL, ORRERY_PLAN_MAX_ENTRIES, ORRERY_PLAN_TOOL, ORRERY_READ_TOOL, ORRERY_TEXT_MAX,
    step_refusals,
};
use orrery_contracts::acp::{Notice, Plan, PlanEntry, PlanEntryPriority, PlanEntryStatus, SessionUpdate};
use orrery_contracts::agents::{AgentHost, LocalMcpCallContext, LocalMcpServer, LocalMcpToolResult, TurnDeliverable};
use orrery_guards::peer_tool_policy::{PeerToolPolicyRefusal, bounded_peer_signal};
use orrery_js::json::{quote, to_value};
use orrery_js::string::{len, slice, trim};
use orrery_mcp::{call_local_mcp_tool, memory_tool_policy_refusal};
use serde_json::{Map, Value};

pub use self::read::OrreryReadOptions;
use crate::adapter::{McpError, SdkMcpServer, SdkMcpTools};
use crate::js::{items_of, text_of};
use crate::permission_bridge::ClaudeSdkPermissionBridge;
use crate::tool_only::{LiveTurn, thrown_in_tool, tool_failure};

/// The in-process server's name: Claude's tools from it are `mcp__orrery__<tool>`.
pub const ORRERY_SDK_SERVER: &str = "orrery";
/// The name Claude calls Orrery's read by.
pub const CLAUDE_ORRERY_READ: &str = "mcp__orrery__read_file";
/// The names Claude calls Orrery's step tools by.
pub const CLAUDE_ORRERY_DELIVERABLE: &str = "mcp__orrery__report_deliverable";
pub const CLAUDE_ORRERY_PLAN: &str = "mcp__orrery__update_plan";
/// Claude Code's own tool that Orrery's read replaces.
pub const CLAUDE_NATIVE_READ: &str = "Read";
/// Claude's tool-use key in an MCP request's `_meta`.
const TOOL_USE_META: &str = "claudecode/toolUseId";
/// Keeps a tool in Claude's list from the start, never behind its ToolSearch (the SDK's `alwaysLoad`).
const ALWAYS_LOAD_META: &str = "anthropic/alwaysLoad";

/// Whether a file is there now, on the agent's host.
pub type FileExists = Rc<dyn Fn(String) -> LocalBoxFuture<'static, Result<bool>>>;

/// What the step tools see of the session: its live turn, that turn's deliverables, and the step's
/// record.
pub struct OrreryStepToolsOptions {
    pub live_turn: LiveTurn,
    /// This turn's deliverables, as the step gave them (`PromptOptions::turn`); none outside a step.
    pub deliverables: Rc<dyn Fn() -> Vec<TurnDeliverable>>,
    pub exists: FileExists,
    /// Puts an update on the step, as the session's own updates are.
    pub emit: Rc<dyn Fn(SessionUpdate)>,
    pub logger: Rc<dyn Logger>,
}

/// The peer tools on this route (#376; experimental `peer-collaboration`): the engine's
/// `orrery-peers` server, answered on the in-process `orrery` server under the same tool names, by
/// Orrery's policy for each call (`authorize_peer_tool`). Claude's role subagents share the session's
/// participant, so their calls are the step's.
pub struct OrreryPeerToolsOptions {
    pub server: Rc<dyn LocalMcpServer>,
    pub bridge: Rc<ClaudeSdkPermissionBridge>,
}

/// Orrery's project memory tools on this route (#1815): the engine's `orrery-memory` server
/// (`in_process_memory_server`), answered on the in-process `orrery` server as
/// `mcp__orrery__memory_search`, … by Orrery's policy for each call (`authorize_memory_tool`). Always in
/// Claude's tool list, never deferred behind its ToolSearch, as on the ACP route.
pub struct OrreryMemoryToolsOptions {
    pub server: Rc<dyn LocalMcpServer>,
    pub bridge: Rc<ClaudeSdkPermissionBridge>,
    pub logger: Rc<dyn Logger>,
}

/// The tools of the `orrery` server.
#[derive(Default)]
pub struct OrreryTools {
    pub read: Option<OrreryReadOptions>,
    pub step: Option<OrreryStepToolsOptions>,
    pub peers: Option<OrreryPeerToolsOptions>,
    pub memory: Option<OrreryMemoryToolsOptions>,
}

/// Claude's view of Orrery's own tools: one in-process server, `orrery`, with the tools it is given.
pub fn claude_sdk_orrery_server(tools: OrreryTools) -> SdkMcpServer {
    SdkMcpServer {
        name: ORRERY_SDK_SERVER.to_owned(),
        version: "1".to_owned(),
        instructions: None,
        tools: Rc::new(tools),
    }
}

#[async_trait(?Send)]
impl SdkMcpTools for OrreryTools {
    async fn list(&self, _params: Option<Value>, _signal: AbortSignal) -> Result<Value, McpError> {
        let mut tools = Vec::new();
        if self.read.is_some() {
            tools.push(read::tool_spec());
        }
        if self.step.is_some() {
            tools.extend([deliverable_tool(), plan_tool()]);
        }
        // The peer tools (#376), as the node's grant lists them: `mcp__orrery__peer_send`, …
        if let Some(peers) = &self.peers {
            tools.extend(peers.server.tools().iter().map(to_value));
        }
        // The project memory tools (#1815) the owner opted in to: `mcp__orrery__memory_search`, …
        if let Some(memory) = &self.memory {
            tools.extend(memory.server.tools().iter().map(|tool| {
                let mut listed = to_value(tool);
                listed["_meta"] = json!({ ALWAYS_LOAD_META: true });
                listed
            }));
        }
        Ok(json!({ "tools": tools }))
    }

    async fn call(&self, params: Value, signal: AbortSignal) -> Result<Value, McpError> {
        let tool_use_id = text_of(params.get("_meta").and_then(|meta| meta.get(TOOL_USE_META)));
        let name = text_of(params.get("name")).unwrap_or_default();
        let args = params.get("arguments");
        if let Some(read) = &self.read
            && name == ORRERY_READ_TOOL
        {
            return Ok(read.read(args, tool_use_id, &signal).await);
        }
        if let Some(step) = &self.step {
            if name == ORRERY_PLAN_TOOL {
                return Ok(step.update_plan(args));
            }
            if name == ORRERY_DELIVERABLE_TOOL {
                return Ok(step.report_deliverable(args, &signal).await);
            }
        }
        if let Some(peers) = &self.peers
            && peers.server.tools().iter().any(|tool| tool.name == name)
        {
            return peers
                .call(name, args, tool_use_id, &signal)
                .await
                .map_err(|error| thrown_in_tool(&error));
        }
        if let Some(memory) = &self.memory
            && memory.server.tools().iter().any(|tool| tool.name == name)
        {
            return Ok(memory.call(name, args, tool_use_id, &signal).await);
        }
        let name = quote(&slice(name, 0, Some(64)));
        Ok(tool_failure(&format!("Orrery has no tool named {name}.")))
    }
}

fn answer(text: impl Into<String>) -> Value {
    json!({ "content": [{ "type": "text", "text": text.into() }] })
}

fn tool(name: &str, description: &str, input_schema: Value) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": input_schema,
        "annotations": { "readOnlyHint": true, "openWorldHint": false },
    })
}

fn plan_tool() -> Value {
    let description = "Replaces the plan Orrery shows on this step with these entries, in order. Keep one entry \
                       in_progress while you work on it, and send the whole plan each time.";
    let schema = json!({
        "type": "object",
        "properties": {
            "entries": {
                "type": "array",
                "minItems": 1,
                "maxItems": ORRERY_PLAN_MAX_ENTRIES,
                "items": {
                    "type": "object",
                    "properties": {
                        "content": {
                            "type": "string",
                            "maxLength": ORRERY_TEXT_MAX,
                            "description": "What this step of the plan does",
                        },
                        "status": { "type": "string", "enum": ["pending", "in_progress", "completed"] },
                        "priority": { "type": "string", "enum": ["high", "medium", "low"] },
                    },
                    "required": ["content", "status"],
                    "additionalProperties": false,
                },
            },
        },
        "required": ["entries"],
        "additionalProperties": false,
    });
    tool(ORRERY_PLAN_TOOL, description, schema)
}

fn deliverable_tool() -> Value {
    let description = "Tells Orrery that one of this step's deliverables is written. Name it as the task's \
                       deliverables block does, by name or exact path, once its file is in place. Orrery checks the \
                       file is there and shows the report on the step; every deliverable is still checked when your \
                       turn ends.";
    let schema = json!({
        "type": "object",
        "properties": {
            "deliverable": {
                "type": "string",
                "description":
                    "The deliverable's name, or its exact path, as the deliverables block in the task lists it",
            },
            "note": {
                "type": "string",
                "maxLength": ORRERY_TEXT_MAX,
                "description": "One or two sentences on what it holds",
            },
        },
        "required": ["deliverable"],
        "additionalProperties": false,
    });
    tool(ORRERY_DELIVERABLE_TOOL, description, schema)
}

impl OrreryPeerToolsOptions {
    /// Answered in Orrery's process for the session's live turn; outside one the handlers refuse.
    async fn call(
        &self,
        name: &str,
        args: Option<&Value>,
        tool_use_id: Option<&str>,
        signal: &AbortSignal,
    ) -> Result<Value> {
        let turn = self.bridge.live_turn();
        let mut ends = signal.clone();
        if let Some(turn) = &turn {
            // Orrery's policy decides it as on the ACP relay: the grant stands in for the default only.
            let refused = self.bridge.authorize_peer_tool(name, tool_use_id, signal).await;
            if let Some(refused) = refused {
                return Ok(tool_failure(refused));
            }
            ends = AbortSignal::any([signal, &turn.signal]);
        }
        // Bound by the request, the turn (the call ends with it) and the server's own deadline.
        let signal = bounded_peer_signal(&ends, self.server.timeout_ms());
        let context = LocalMcpCallContext {
            turn_id: turn.map(|turn| turn.id),
            // Claude's own tool use id: a repeated delivery of one call derives the same send key.
            tool_call_id: tool_use_id.filter(|id| !id.is_empty()).map(str::to_owned),
            committing: None,
        };
        let said = self.server.call(name, given(args), signal, context).await?;
        Ok(tool_result(&said))
    }
}

impl OrreryMemoryToolsOptions {
    async fn call(&self, name: &str, args: Option<&Value>, tool_use_id: Option<&str>, signal: &AbortSignal) -> Value {
        let args = given(args);
        let turn = self.bridge.live_turn();
        // Decided, and recorded on the step, as on the ACP relay; outside a live turn it is refused.
        let refused = self
            .bridge
            .authorize_memory_tool(name, &args, tool_use_id, signal)
            .await;
        if let Some(refused) = refused {
            return tool_failure(refused);
        }
        // The turn it was asked in, never a later one; the server's deadline runs from here.
        let now = self.bridge.live_turn().map(|now| now.id);
        let Some(turn) = turn.filter(|turn| now.as_ref() == Some(&turn.id)) else {
            return tool_failure(memory_tool_policy_refusal(PeerToolPolicyRefusal::NoTurn));
        };
        let ends = AbortSignal::any([signal, &turn.signal]);
        let ends = bounded_peer_signal(&ends, self.server.timeout_ms());
        let id = tool_use_id.filter(|id| !id.is_empty()).map(str::to_owned);
        let said = call_local_mcp_tool(&self.server, name, args, &ends, Some(turn.id), id, &*self.logger).await;
        tool_result(&said)
    }
}

/// What Claude passed, `{}` when it passed nothing.
fn given(args: Option<&Value>) -> Value {
    let args = args.filter(|args| !args.is_null()).cloned();
    args.unwrap_or_else(|| json!({}))
}

fn tool_result(said: &LocalMcpToolResult) -> Value {
    let mut result = Map::from_iter([("content".to_owned(), to_value(&said.content))]);
    if said.is_error == Some(true) {
        result.insert("isError".to_owned(), true.into());
    }
    result.into()
}

impl OrreryStepToolsOptions {
    /// `update_plan`: the step's plan, replaced whole, as `TodoWrite` replaces it.
    fn update_plan(&self, args: Option<&Value>) -> Value {
        if (self.live_turn)().is_none() {
            return tool_failure(step_refusals::NO_TURN);
        }
        let entries = items_of(args.and_then(|args| args.get("entries")));
        let entries: Option<Vec<PlanEntry>> = entries.iter().map(plan_entry).collect();
        let Some(entries) = entries.filter(|entries| (1..=ORRERY_PLAN_MAX_ENTRIES).contains(&entries.len())) else {
            return tool_failure(step_refusals::BAD_PLAN);
        };
        let completed = |entry: &&PlanEntry| entry.status == PlanEntryStatus::Completed;
        let done = entries.iter().filter(completed).count();
        let said = format!("Plan updated: {} entries, {done} completed.", entries.len());
        (self.emit)(SessionUpdate::Plan(Plan { entries, meta: None }));
        answer(said)
    }

    /// `report_deliverable`: one of this turn's deliverables, said on the step once its file is there.
    async fn report_deliverable(&self, args: Option<&Value>, signal: &AbortSignal) -> Value {
        // The turn the call came in: a report lands on that step or on none (a pooled session moves on).
        let Some(turn) = (self.live_turn)().filter(|_| !signal.aborted()) else {
            return tool_failure(step_refusals::NO_TURN);
        };
        let Some(asked) = text_of(args.and_then(|args| args.get("deliverable"))) else {
            return tool_failure(step_refusals::BAD_REPORT);
        };
        let note = match args.and_then(|args| args.get("note")) {
            None => "",
            Some(Value::String(note)) if len(note) <= ORRERY_TEXT_MAX => trim(note),
            Some(_) => return tool_failure(step_refusals::BAD_REPORT),
        };
        let all = (self.deliverables)();
        if all.is_empty() {
            return tool_failure(step_refusals::NO_DELIVERABLES);
        }
        let wanted = trim(asked);
        let by_name = || all.iter().find(|d| d.name.as_deref() == Some(wanted));
        let Some(found) = all.iter().find(|d| d.path == wanted).or_else(by_name) else {
            let labels: Vec<&str> = all.iter().map(label).collect();
            let (bad, labels) = (step_refusals::BAD_REPORT, labels.join(", "));
            return tool_failure(&format!("{bad} This step's deliverables: {labels}."));
        };
        let path = &found.path;
        let there = match (self.exists)(path.clone()).await {
            Ok(there) => there,
            Err(error) => {
                let fields = json!({ "error": describe_error(&error) });
                self.logger
                    .warn("Orrery could not check a reported deliverable", fields);
                return tool_failure(step_refusals::FAILED);
            }
        };
        // The turn may have ended, or the call been cancelled, while the host was asked: nothing is said on
        // a step after it, and never on a later turn's step.
        if (self.live_turn)().is_none_or(|now| now != turn) || signal.aborted() {
            return tool_failure(step_refusals::NO_TURN);
        }
        if !there {
            return tool_failure(&format!(
                "Nothing is at {path} yet. Write the deliverable there first, then report it."
            ));
        }
        let label = label(found);
        let mut reported = Map::from_iter([("path".to_owned(), Value::from(path.as_str()))]);
        if let Some(name) = found.name.as_deref().filter(|name| !name.is_empty()) {
            reported.insert("name".to_owned(), name.into());
        }
        let meta = Map::from_iter([("orrery".to_owned(), json!({ "deliverableReported": reported }))]);
        let mut notice = Notice::new("info", format!("Deliverable reported: {label}"));
        if !note.is_empty() {
            notice = notice.with_description(note);
        }
        (self.emit)(SessionUpdate::Notice(notice.with_meta(meta)));
        answer(format!(
            "Reported {label} ({path}). Orrery checks every deliverable when your turn ends."
        ))
    }
}

fn label(deliverable: &TurnDeliverable) -> &str {
    deliverable.name.as_deref().unwrap_or(&deliverable.path)
}

fn plan_entry(entry: &Value) -> Option<PlanEntry> {
    let content = text_of(entry.get("content"))?;
    if trim(content).is_empty() || len(content) > ORRERY_TEXT_MAX {
        return None;
    }
    let status = match text_of(entry.get("status"))? {
        "pending" => PlanEntryStatus::Pending,
        "in_progress" => PlanEntryStatus::InProgress,
        "completed" => PlanEntryStatus::Completed,
        _ => return None,
    };
    let priority = match entry.get("priority") {
        None => PlanEntryPriority::Medium,
        Some(priority) => match text_of(Some(priority))? {
            "high" => PlanEntryPriority::High,
            "medium" => PlanEntryPriority::Medium,
            "low" => PlanEntryPriority::Low,
            _ => return None,
        },
    };
    Some(PlanEntry {
        content: content.to_owned(),
        status,
        priority,
        meta: None,
    })
}

/// Why a session cannot have Orrery's read, or `None` when it can: only where Orrery reads the very
/// files Claude works on, with reads bound to a file's identity. `recorded` is whether the session
/// records each read before its I/O (`record_fs_operation`).
pub fn claude_sdk_orrery_read_refusal(
    agent_id: &str,
    remote_host_id: Option<&str>,
    host: Option<&dyn AgentHost>,
    recorded: bool,
) -> Option<OrreryError> {
    let refusal = |why: String, details: Value| {
        let message = format!("agent {agent_id} has claudeCode.read: orrery, {why}");
        Some(OrreryError::new(ErrorCode::NotSupported, message).with_details(details))
    };
    let agent = || json!({ "agentId": agent_id });
    if let Some(remote) = remote_host_id {
        return refusal(
            format!(
                "but its Claude Code runs on host {remote}, whose files Orrery does not read. Orrery refuses the \
                 session rather than read its own files instead; remove read: orrery to run it there."
            ),
            json!({ "agentId": agent_id, "host": remote }),
        );
    }
    if host.is_none_or(|host| host.fs().bound().is_none()) {
        let why = "and this host cannot bind a read to the file it decided.";
        return refusal(why.to_owned(), agent());
    }
    if !recorded {
        let why = "and this session has no record of Orrery's file reads; Orrery reads nothing it has not first \
                   recorded.";
        return refusal(why.to_owned(), agent());
    }
    None
}
