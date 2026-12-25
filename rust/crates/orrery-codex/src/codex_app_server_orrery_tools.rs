//! Orrery's own tools on the Codex app-server route (#1173), given to Codex as app-server dynamic
//! tools: one namespace, `orrery`, declared on `thread/start` (`dynamicTools`, experimental, so the
//! handshake asks for Codex's experimental API), each call coming back to Orrery as an
//! `item/tool/call` request that Orrery answers itself. The tools and their texts are the Claude
//! SDK route's (#1142, `orrery-claude`), so a model sees the same tools on both.
//!
//! - **`read_file`**: a file read Orrery performs itself, on Orrery's host and outside Codex's
//!   sandbox, so it is **off unless explicitly admitted** (`read`, the engine's recorder):
//!   a session without it neither declares the tool nor reads, and refuses a call to it (a
//!   resumed thread may still offer it) before anything is looked at (#1638 review). Admitted, it
//!   gets the checks an ACP agent's `fs/read_text_file` gets (the ACP session), in the same order:
//!   1. The call must be for this session's thread and its live turn.
//!   2. The path must be absolute and inside the session's directories, and not one of Orrery's
//!      own files (C4-01).
//!   3. Links are followed and the file reached must still be inside those directories; the
//!      policy decides both the path as written and the file reached, and the stricter answer
//!      stands (`resolve_owned_fs_target`, `stricter_explanation`).
//!   4. Only an ordinary file is read, bound to the identity the decision saw (`bind_owned_fs`).
//!   5. The policy decides the read as `Read <path>` of kind `read`: an allow reads it; an ask
//!      goes to a person with one-time options only, and the policy is read again after the
//!      answer; a deny, or anything else, refuses it.
//!   6. The authorization is recorded durably before the I/O (`agent.fs.authorized`), and its
//!      outcome after (`agent.fs.completed`); there is no read without that record: one that
//!      cannot be written, or a recorder that is missing, refuses the read before any I/O.
//!   7. In the step that starts the I/O the policy is read again and must still allow it, the
//!      turn must be the same live one, and the path must still reach the very file bound; the
//!      read checks that identity again on the open descriptor (`read_bound`), bounded in size.
//!   8. After the read and its record, before anything is returned, the policy, the turn and
//!      the authorization must still hold; otherwise Codex gets no contents.
//!
//!   Nothing about what a path leads to is told before the read is authorized: such a path is
//!   decided as written first, and a caller refused there hears what any refused read hears.
//!   Codex's own shell reads are untouched: they still run in its sandbox (a non-goal of #1173).
//! - **`update_plan`**: the step's plan, replaced whole, as an ACP `plan` update.
//! - **`report_deliverable`**: one of this turn's deliverables said on the step once its file is
//!   there; the step still checks every deliverable when the turn ends.
//!
//! Arguments are untrusted: each is checked before anything is looked at. A refused call is
//! answered `success: false` with a fixed text and performs no I/O. Calls from any other thread
//! (a subagent's, #1183) are refused: Orrery's tools answer the session's own thread only.
//!
//! From packages/agents/src/codex-app-server-orrery-tools.ts.

mod read_file;

use std::rc::Rc;

use orrery_base::{AbortReason, AbortSignal, LocalBoxFuture, Logger, OrreryError, Result, describe_error, json};
use orrery_contracts::acp::{Plan, PlanEntry, PlanEntryPriority, PlanEntryStatus, SessionUpdate, ToolCallUpdate};
use orrery_contracts::agents::{
    AgentHost, AskPermission, LocalMcpCallContext, LocalMcpContent, LocalMcpServer, LocalMcpToolResult, PermissionInfo,
    PermissionRuleRecord, ProtectedPaths, RecordFsOperation, TurnDeliverable,
};
use orrery_guards::judged_lane::{JudgedLane, ReloadPolicy};
use orrery_guards::memory_tool_names::{ORRERY_MEMORY_SERVER, is_orrery_memory_tool};
use orrery_guards::peer_tool_policy::{
    PeerToolPolicyOptions, PeerToolPolicyRefusal, PeerToolTurn, bounded_peer_signal, decide_peer_tool_call,
    peer_tool_policy_title,
};
use orrery_guards::peer_tools::ORRERY_PEERS_SERVER;
use orrery_guards::permissions::PermissionEvalContext;
use orrery_js::string::{len, trim};
use orrery_mcp::{call_local_mcp_tool, memory_tool_policy_refusal};
use serde_json::Value;

pub use self::read_file::numbered;
use crate::codex_protocol::v0_180_0::types::{
    DynamicToolCallOutputContentItem, DynamicToolCallResponse, DynamicToolFunctionSpec, DynamicToolNamespaceSpec,
    DynamicToolNamespaceTool, DynamicToolSpec,
};
use crate::json::text;
use crate::start::microtask;

/// The namespace Codex shows Orrery's tools under, as the Claude route's in-process server is named.
pub const CODEX_ORRERY_NAMESPACE: &str = "orrery";
pub const ORRERY_READ_TOOL: &str = "read_file";
pub const ORRERY_DELIVERABLE_TOOL: &str = "report_deliverable";
pub const ORRERY_PLAN_TOOL: &str = "update_plan";
/// Lines read when the model names no `limit`.
pub const ORRERY_READ_DEFAULT_LIMIT: u64 = 2000;
/// Longest line given whole; the rest of a longer one is cut.
pub const ORRERY_READ_LINE_MAX: usize = 2000;
/// The largest file Orrery reads (bytes); bounded on the verified descriptor (`read_bound`'s
/// `max_bytes`).
pub const ORRERY_READ_MAX_FILE_BYTES: i64 = 4 * 1024 * 1024;
/// Most characters one read returns; past it the text stops and says where to go on from.
pub const ORRERY_READ_MAX_CHARS: usize = 256 * 1024;
/// Most entries a plan holds.
pub const ORRERY_PLAN_MAX_ENTRIES: usize = 50;
/// Most characters of one plan entry or of a deliverable's note.
pub const ORRERY_TEXT_MAX: usize = 500;

/// What Codex is told when Orrery does not read a file. Fixed text: nothing from the file system.
pub mod read_refusals {
    pub const NO_TURN: &str = "Orrery reads files only during a live turn; the file was not read.";
    pub const BAD_INPUT: &str = "Orrery did not read the file: file_path must be an absolute path, and offset and \
                                 limit positive whole numbers.";
    pub const OUTSIDE: &str = "Orrery did not read the file: it is outside the session's directories.";
    pub const OUTSIDE_LINKED: &str =
        "Orrery did not read the file: once links are followed it is outside the session's directories.";
    pub const UNRESOLVABLE: &str = "Orrery did not read the file: its path cannot be resolved.";
    pub const PROTECTED: &str = "Orrery keeps this path from agents; the file was not read.";
    pub const NOT_FILE: &str =
        "Orrery did not read the file: it is not an ordinary file, or its identity cannot be established.";
    pub const MISSING: &str = "File does not exist.";
    pub const TOO_LARGE: &str = "Orrery did not read the file: it is larger than 4 MiB, the most Orrery reads. Read a \
                                 smaller file, or look into this one with a shell command.";
    pub const UNRECORDED: &str = "Orrery did not read the file: the read could not be recorded, so it did not start.";
    pub const CHANGED: &str =
        "Orrery did not read the file: the policy, the turn or the file changed before the read started.";
    pub const WITHHELD: &str = "Orrery did not hand over the file's contents: the turn ended or the policy changed \
                                before they could be delivered.";
    pub const DENIED: &str = "Orrery's permission policy does not allow this read; the file was not read.";
    pub const DECLINED: &str = "A person declined this read; the file was not read.";
    pub const NO_ANSWERER: &str =
        "Orrery's policy asks a person about this read, and no one can answer here; the file was not read.";
    pub const UNANSWERED: &str = "No one allowed this read; the file was not read.";
    pub const FAILED: &str = "Orrery could not read the file.";
}

/// What Codex is told by the step tools. Fixed text, apart from the names Orrery itself gave the step.
pub mod step_refusals {
    pub const NO_TURN: &str = "Orrery takes this only during a live turn.";
    pub const BAD_PLAN: &str = "Orrery did not take the plan: entries must be 1 to 50 items, each with content (at \
                                most 500 characters) and status pending, in_progress or completed.";
    pub const BAD_REPORT: &str = "Orrery did not take the report: deliverable must name one of this step's \
                                  deliverables, and note be at most 500 characters.";
    pub const NO_DELIVERABLES: &str = "This step asks for no deliverables, so there is nothing to report.";
    pub const FAILED: &str = "Orrery could not check the deliverable.";
}

/// What Codex is told about a call Orrery does not take at all.
pub mod tool_refusals {
    /// A thread that has Orrery's tools from an earlier session (Codex keeps them with the thread)
    /// but not from this one.
    pub const OFF: &str = "Orrery's tools are not on in this session; nothing was done.";
    /// Orrery's read runs on Orrery's host, outside Codex's sandbox: only where it is admitted.
    pub const READ_OFF: &str = "Orrery's file read is not admitted in this session; the file was not read.";
    /// A resumed thread can keep the memory tools of an earlier session after the owner turned them off.
    pub const MEMORY_OFF: &str =
        "Orrery's project memory tools are not on in this session; nothing was searched or kept.";
    pub const OTHER_THREAD: &str = "Orrery's tools answer only the session's own thread; nothing was done.";
    pub const UNKNOWN: &str = "Orrery has no such tool; nothing was done.";
}

fn read_spec() -> DynamicToolNamespaceTool {
    let description = format!(
        "Reads a text file from the local filesystem. Orrery performs the read itself, after checking its permission \
         policy, and may ask a person first. file_path must be an absolute path inside the session's directories. By \
         default it reads up to {ORRERY_READ_DEFAULT_LIMIT} lines from the start of the file; offset (1-based line \
         number) and limit read part of a longer file. Lines longer than {ORRERY_READ_LINE_MAX} characters are cut. \
         The result numbers each line, cat -n style, starting at 1; the numbers are not part of the file."
    );
    let schema = json!({
        "type": "object",
        "properties": {
            "file_path": { "type": "string", "description": "The absolute path to the file to read" },
            "offset": {
                "type": "integer",
                "minimum": 1,
                "description":
                    "The line number to start reading from. Only provide if the file is too large to read at once",
            },
            "limit": {
                "type": "integer",
                "minimum": 1,
                "description": "The number of lines to read. Only provide if the file is too large to read at once",
            },
        },
        "required": ["file_path"],
        "additionalProperties": false,
    });
    function(ORRERY_READ_TOOL, description, schema)
}

fn plan_spec() -> DynamicToolNamespaceTool {
    let description = "Replaces the plan Orrery shows for this step with the entries given, in order. Send the whole \
                       plan each time, marking entries in_progress and completed as the work goes on.";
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
    function(ORRERY_PLAN_TOOL, description.to_owned(), schema)
}

fn deliverable_spec() -> DynamicToolNamespaceTool {
    let description = "Tells Orrery that one of this step's deliverables is written. Write the file at its exact path \
                       first. Orrery still checks every deliverable when the turn ends.";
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
    function(ORRERY_DELIVERABLE_TOOL, description.to_owned(), schema)
}

fn function(name: &str, description: String, input_schema: Value) -> DynamicToolNamespaceTool {
    DynamicToolNamespaceTool::Function(DynamicToolFunctionSpec {
        name: name.to_owned(),
        description,
        input_schema,
        output_schema: None,
        defer_loading: None,
    })
}

/// The `dynamicTools` Orrery declares on `thread/start`: one namespace, `orrery`, with the plan and
/// deliverable tools, and the read only when `read` admits it.
pub fn codex_orrery_tool_specs(
    read: bool,
    peers: Option<&dyn LocalMcpServer>,
    memory: Option<&dyn LocalMcpServer>,
) -> Vec<DynamicToolSpec> {
    let mut tools = Vec::new();
    if read {
        tools.push(read_spec());
    }
    tools.push(plan_spec());
    tools.push(deliverable_spec());
    // The peer tools (#376), as the node's grant lists them, and the project memory tools (#1815) the
    // owner opted in to.
    for tool in [peers, memory].into_iter().flatten().flat_map(LocalMcpServer::tools) {
        let schema = Value::Object(tool.input_schema.clone());
        tools.push(function(&tool.name, tool.description.clone(), schema));
    }
    vec![DynamicToolSpec::Namespace(DynamicToolNamespaceSpec {
        name: CODEX_ORRERY_NAMESPACE.to_owned(),
        description: "Orrery's own tools: Orrery runs them itself, under its permission policy.".to_owned(),
        tools,
    })]
}

/// The live turn a call is answered in, as the session sees it.
#[derive(Clone)]
pub struct CodexOrreryTurn {
    /// Codex's turn id.
    pub id: String,
    /// Aborted when the turn is cancelled or ends.
    pub signal: AbortSignal,
    /// Whether this is still the session's live, uncancelled turn on the same connection.
    pub live: Rc<dyn Fn() -> bool>,
    /// This turn's deliverables, as the step gave them (`PromptOptions::turn`); none outside a step.
    pub deliverables: Vec<TurnDeliverable>,
}

impl CodexOrreryTurn {
    fn live(&self) -> bool {
        (self.live)()
    }
}

/// The live turn when it is the one named, or `None` (none, another one, cancelled).
pub type CodexLiveTurn = Rc<dyn Fn(&str) -> LocalBoxFuture<'static, Option<CodexOrreryTurn>>>;

pub struct CodexOrreryToolsOptions {
    /// The session's id, for the asks it puts to a person.
    pub session_id: String,
    /// The session's thread: calls from any other are refused.
    pub thread_id: Rc<dyn Fn() -> String>,
    pub live_turn: CodexLiveTurn,
    /// The session's directories: its working directory first.
    pub roots: Vec<String>,
    /// Orrery's own files: never read, whatever the policy says (C4-01).
    pub protected_paths: Option<ProtectedPaths>,
    /// Orrery's own machine, whose file system reads bound to a file's identity (`bound`) and checks
    /// deliverables.
    pub host: Rc<dyn AgentHost>,
    /// The policy as it is now, read again for every decision.
    pub policy: ReloadPolicy,
    pub scope: PermissionEvalContext,
    /// Who answers a read the policy puts to a person: the chosen option, or `None`. Without one, no
    /// one. Its last argument is the judge's view of the read (#1186), when one was asked and did
    /// not allow it.
    pub ask_permission: Option<AskPermission>,
    /// The judged read lane (#1186), off unless given: a plain-language rule may allow one read the
    /// typed rules ask about, once, of an existing file Orrery resolved with no link, shown to the
    /// judge by its verified workspace-relative path and bound by identity. The read then opens that
    /// file and checks it again on the descriptor, and the lane's whole check runs again before the
    /// contents go back.
    pub judge_read: Option<Rc<dyn JudgedLane>>,
    /// A host that cannot hold or record an ask fails the turn, as on the ACP route.
    pub on_ask_failed: Option<Rc<dyn Fn(&str, &OrreryError)>>,
    /// Orrery's read, admitted explicitly; without it, every call to it is refused before anything is
    /// looked at. This is the engine's durable record of Orrery's own file executor (#703), required:
    /// no read happens without its authorization recorded first.
    pub read: Option<RecordFsOperation>,
    /// Each decision about a read, for the run log (`fs:` decisions, as on the ACP route).
    pub on_permission: Option<Rc<dyn Fn(PermissionInfo)>>,
    /// The session's updates: a plan, a reported deliverable.
    pub emit: Rc<dyn Fn(SessionUpdate)>,
    /// The peer tools (#376; experimental `peer-collaboration`): the engine's `orrery-peers` server,
    /// its tools answered in this namespace. Only for the session's own thread, as every tool here: a
    /// subagent thread's call is refused, and it shares no participant of its own.
    pub peers: Option<Rc<dyn LocalMcpServer>>,
    /// Orrery's project memory tools (#1815): the engine's `orrery-memory` server
    /// (`in_process_memory_server`), those this session is offered now. Each call is decided by the
    /// policy as `orrery-memory: <tool>`.
    pub memory: Option<Rc<dyn LocalMcpServer>>,
    pub logger: Rc<dyn Logger>,
}

impl CodexOrreryToolsOptions {
    fn note(&self, call_id: Option<&str>, title: &str, decision: String, rule: Option<PermissionRuleRecord>) {
        if let Some(on_permission) = &self.on_permission {
            on_permission(PermissionInfo {
                tool_call_id: call_id.map(str::to_owned),
                title: title.to_owned(),
                decision,
                rule,
                subagent: None,
            });
        }
    }

    /// Orrery's policy for one call to a tool of one of its own servers, recorded on the step.
    async fn decide(
        &self,
        server: &str,
        tool: &str,
        raw_input: Option<&Value>,
        call_id: Option<&str>,
        turn: &CodexOrreryTurn,
    ) -> Result<(), PeerToolPolicyRefusal> {
        let title = peer_tool_policy_title(tool, server);
        let note = |decision, rule| self.note(call_id, &title, decision, rule);
        decide_peer_tool_call(PeerToolPolicyOptions {
            server,
            tool,
            raw_input,
            tool_call_id: call_id,
            session_id: &self.session_id,
            policy: self.policy.clone(),
            scope: self.scope.clone(),
            turn: PeerToolTurn {
                id: turn.id.clone(),
                signal: turn.signal.clone(),
            },
            live: turn.live.clone(),
            ask: self.ask_permission.clone(),
            on_ask_failed: self.on_ask_failed.clone(),
            note: &note,
        })
        .await
    }
}

fn answer(text: impl Into<String>, success: bool) -> DynamicToolCallResponse {
    DynamicToolCallResponse {
        content_items: vec![DynamicToolCallOutputContentItem::InputText { text: text.into() }],
        success,
    }
}

fn refusal(text: impl Into<String>) -> DynamicToolCallResponse {
    answer(text, false)
}

/// Codex's `item/tool/call`, answered. `o` of `None`: the session has none of Orrery's tools (a
/// resumed thread keeps the ones an earlier session declared), so every call is refused.
pub async fn answer_codex_orrery_tool(
    o: Option<&CodexOrreryToolsOptions>,
    params: &Value,
) -> Result<DynamicToolCallResponse> {
    let Some(o) = o else {
        return Ok(refusal(tool_refusals::OFF));
    };
    if text(params, "threadId") != Some(&(o.thread_id)()) {
        return Ok(refusal(tool_refusals::OTHER_THREAD));
    }
    let call_id = text(params, "callId").filter(|id| !id.is_empty());
    if text(params, "namespace") != Some(CODEX_ORRERY_NAMESPACE) {
        return Ok(refusal(tool_refusals::UNKNOWN));
    }
    let live_turn = async || {
        let turn = match text(params, "turnId") {
            Some(id) if !id.is_empty() => (o.live_turn)(id).await,
            _ => None,
        };
        // Whether it still is, is looked at once the lines that came with this call are read.
        microtask().await;
        turn
    };
    let args = params.get("arguments");
    match text(params, "tool") {
        Some(ORRERY_READ_TOOL) => {
            // Not admitted: refused before the turn, the path or the policy is looked at.
            let Some(record) = &o.read else {
                o.note(call_id, "Read", "fs:read-not-admitted".to_owned(), None);
                return Ok(refusal(tool_refusals::READ_OFF));
            };
            Ok(read_file::read_file(o, record, live_turn().await, call_id, args).await)
        }
        Some(ORRERY_PLAN_TOOL) => Ok(update_plan(o, live_turn().await.as_ref(), args)),
        Some(ORRERY_DELIVERABLE_TOOL) => Ok(report_deliverable(o, live_turn().await.as_ref(), call_id, args).await),
        Some(tool) => match &o.peers {
            Some(peers) if peers.tools().iter().any(|offered| offered.name == tool) => {
                peer_tool(o, peers.as_ref(), tool, live_turn().await, call_id, args).await
            }
            _ if is_orrery_memory_tool(ORRERY_MEMORY_SERVER, tool) => {
                Ok(memory_tool(o, live_turn().await, tool, call_id, args).await)
            }
            _ => Ok(refusal(tool_refusals::UNKNOWN)),
        },
        None => Ok(refusal(tool_refusals::UNKNOWN)),
    }
}

async fn peer_tool(
    o: &CodexOrreryToolsOptions,
    peers: &dyn LocalMcpServer,
    tool: &str,
    turn: Option<CodexOrreryTurn>,
    call_id: Option<&str>,
    args: Option<&Value>,
) -> Result<DynamicToolCallResponse> {
    // Outside the live turn the handlers refuse it; inside, the call ends with the turn.
    let signal = match &turn {
        None => AbortSignal::aborted_with(AbortReason::Default),
        Some(turn) => {
            // Orrery's policy decides it as on the ACP relay: the grant stands in for the default only.
            let decided = o.decide(ORRERY_PEERS_SERVER, tool, None, call_id, turn);
            if let Err(refused) = decided.await {
                return Ok(refusal(refused.text()));
            }
            turn.signal.clone()
        }
    };
    let args = args.filter(|args| !args.is_null()).cloned();
    let context = LocalMcpCallContext {
        turn_id: turn.map(|turn| turn.id),
        // Codex's own id for this call: a repeated delivery of it derives the same send key.
        tool_call_id: call_id.map(str::to_owned),
        committing: None,
    };
    // Bound by the turn and by the server's own deadline, as on the relay.
    let signal = bounded_peer_signal(&signal, peers.timeout_ms());
    let result = peers
        .call(tool, args.unwrap_or_else(|| json!({})), signal, context)
        .await?;
    Ok(answer(said(&result), result.is_error != Some(true)))
}

fn said(result: &LocalMcpToolResult) -> String {
    let said: Vec<&str> = result.content.iter().map(LocalMcpContent::text).collect();
    said.join("\n")
}

/// One of Orrery's project memory tools (#1815), decided and recorded on the step as on the ACP relay.
async fn memory_tool(
    o: &CodexOrreryToolsOptions,
    turn: Option<CodexOrreryTurn>,
    tool: &str,
    call_id: Option<&str>,
    args: Option<&Value>,
) -> DynamicToolCallResponse {
    let note = |decision: &str| {
        let title = peer_tool_policy_title(tool, ORRERY_MEMORY_SERVER);
        o.note(call_id, &title, decision.to_owned(), None);
    };
    let offers = |memory: &&Rc<dyn LocalMcpServer>| memory.tools().iter().any(|offered| offered.name == tool);
    let Some(memory) = o.memory.as_ref().filter(offers) else {
        note("orrery:not-offered");
        return refusal(tool_refusals::MEMORY_OFF);
    };
    let Some(turn) = turn else {
        note("orrery:no-turn");
        return refusal(memory_tool_policy_refusal(PeerToolPolicyRefusal::NoTurn));
    };
    let args = args.filter(|args| !args.is_null()).cloned();
    let args = args.unwrap_or_else(|| json!({}));
    let decided = o.decide(ORRERY_MEMORY_SERVER, tool, Some(&args), call_id, &turn);
    if let Err(refused) = decided.await {
        return refusal(memory_tool_policy_refusal(refused));
    }
    // Bound by the turn and by the server's own deadline, from here.
    let signal = bounded_peer_signal(&turn.signal, memory.timeout_ms());
    let call_id = call_id.map(str::to_owned);
    let result = call_local_mcp_tool(memory, tool, args, &signal, Some(turn.id), call_id, &*o.logger).await;
    answer(said(&result), result.is_error != Some(true))
}

/// `update_plan`: the step's plan, replaced whole.
fn update_plan(
    o: &CodexOrreryToolsOptions,
    turn: Option<&CodexOrreryTurn>,
    args: Option<&Value>,
) -> DynamicToolCallResponse {
    if !turn.is_some_and(CodexOrreryTurn::live) {
        return refusal(step_refusals::NO_TURN);
    }
    let entries = args.and_then(|args| args.get("entries")).and_then(Value::as_array);
    let Some(entries) = entries.filter(|entries| (1..=ORRERY_PLAN_MAX_ENTRIES).contains(&entries.len())) else {
        return refusal(step_refusals::BAD_PLAN);
    };
    let Some(entries) = entries.iter().map(plan_entry).collect::<Option<Vec<_>>>() else {
        return refusal(step_refusals::BAD_PLAN);
    };
    let done = entries
        .iter()
        .filter(|e| e.status == PlanEntryStatus::Completed)
        .count();
    let said = format!("Plan updated: {} entries, {done} completed.", entries.len());
    (o.emit)(SessionUpdate::Plan(Plan { entries, meta: None }));
    answer(said, true)
}

fn plan_entry(entry: &Value) -> Option<PlanEntry> {
    let content = text(entry, "content")?;
    if trim(content).is_empty() || len(content) > ORRERY_TEXT_MAX {
        return None;
    }
    Some(PlanEntry {
        content: content.to_owned(),
        status: match text(entry, "status")? {
            "pending" => PlanEntryStatus::Pending,
            "in_progress" => PlanEntryStatus::InProgress,
            "completed" => PlanEntryStatus::Completed,
            _ => return None,
        },
        priority: match entry.get("priority") {
            None => PlanEntryPriority::Medium,
            Some(priority) => match priority.as_str()? {
                "high" => PlanEntryPriority::High,
                "medium" => PlanEntryPriority::Medium,
                "low" => PlanEntryPriority::Low,
                _ => return None,
            },
        },
        meta: None,
    })
}

/// `report_deliverable`: one of this turn's deliverables, said on the step once its file is there.
async fn report_deliverable(
    o: &CodexOrreryToolsOptions,
    turn: Option<&CodexOrreryTurn>,
    call_id: Option<&str>,
    args: Option<&Value>,
) -> DynamicToolCallResponse {
    let Some(turn) = turn.filter(|turn| turn.live()) else {
        return refusal(step_refusals::NO_TURN);
    };
    let Some(asked) = args.and_then(|args| text(args, "deliverable")) else {
        return refusal(step_refusals::BAD_REPORT);
    };
    let note = match args.and_then(|args| args.get("note")) {
        None => "",
        Some(Value::String(note)) if len(note) <= ORRERY_TEXT_MAX => trim(note),
        Some(_) => return refusal(step_refusals::BAD_REPORT),
    };
    let all = &turn.deliverables;
    if all.is_empty() {
        return refusal(step_refusals::NO_DELIVERABLES);
    }
    let wanted = trim(asked);
    let by_name = || all.iter().find(|d| d.name.as_deref() == Some(wanted));
    let Some(found) = all.iter().find(|d| d.path == wanted).or_else(by_name) else {
        let labels: Vec<&str> = all.iter().map(label).collect();
        return refusal(format!(
            "{} This step's deliverables: {}.",
            step_refusals::BAD_REPORT,
            labels.join(", ")
        ));
    };
    let there = match o.host.fs().exists(&found.path).await {
        Ok(there) => there,
        Err(error) => {
            let fields = json!({"error": describe_error(&error)});
            o.logger.warn("Orrery could not check a reported deliverable", fields);
            return refusal(step_refusals::FAILED);
        }
    };
    // The turn may have ended while the host was asked: nothing is said on a step after it.
    if !turn.live() {
        return refusal(step_refusals::NO_TURN);
    }
    let path = &found.path;
    if !there {
        return refusal(format!(
            "Nothing is at {path} yet. Write the deliverable there first, then report it."
        ));
    }
    let label = label(found);
    // Said on the call's own tool call, which Codex's dynamicToolCall item opened.
    if let Some(call_id) = call_id {
        let mut update = ToolCallUpdate::new(call_id).with("title", format!("Deliverable reported: {label}"));
        if !note.is_empty() {
            update = update.with(
                "content",
                json!([{"type": "content", "content": {"type": "text", "text": note}}]),
            );
        }
        let mut reported = json!({"path": path});
        if let Some(name) = found.name.as_deref().filter(|name| !name.is_empty()) {
            reported["name"] = json!(name);
        }
        let meta = json!({"orrery": {"deliverableReported": reported}});
        (o.emit)(SessionUpdate::ToolCallUpdate(update.with("_meta", meta)));
    }
    answer(
        format!("Reported {label} ({path}). Orrery checks every deliverable when your turn ends."),
        true,
    )
}

fn label(deliverable: &TurnDeliverable) -> &str {
    deliverable.name.as_deref().unwrap_or(&deliverable.path)
}

#[cfg(test)]
mod tests;
