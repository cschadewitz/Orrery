//! Codex's items, plans and reports as what the rest of Orrery reads: ACP session updates and
//! agent reports. Every item is checked against the pinned protocol before its fields are read
//! ([`codex_item_problem`]), so these take the JSON Codex sent.

use std::fmt::Write as _;

use orrery_base::json;
use orrery_contracts::acp::{
    Plan, PlanEntry, PlanEntryPriority, PlanEntryStatus, RequestPermissionRequest, SessionUpdate, ToolCallContent,
    ToolCallUpdate, UsageUpdate,
};
use orrery_contracts::agents::{AgentReport, AgentReportInput, FileDiffChange, HookRunStatus};
use orrery_js::json::number;
use orrery_js::regexp;
use orrery_js::string::slice;
use serde_json::{Map, Value};

use crate::json::{nullable_string, text};

/// The title the ACP route gives a file change (codex-acp 2.18.0), so both routes read alike.
const FILE_CHANGE_TITLE: &str = "Editing files";

/// `item[name]` where it is a list.
fn list<'a>(item: &'a Value, name: &str) -> Option<&'a Vec<Value>> {
    item.get(name).and_then(Value::as_array)
}

/// `item[name]` where it is a string with something in it.
fn filled<'a>(item: &'a Value, name: &str) -> Option<&'a str> {
    text(item, name).filter(|text| !text.is_empty())
}

/// `!!value`.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// A Codex item's status as an ACP tool call status.
fn tool_status(status: Option<&Value>) -> &'static str {
    match status.and_then(Value::as_str) {
        Some("completed") => "completed",
        Some("failed" | "declined") => "failed",
        _ => "in_progress",
    }
}

/// `{ [name]: value, ... }` without the fields that are not there.
fn object<const N: usize>(fields: [(&str, Option<Value>); N]) -> Value {
    let mut out = Map::new();
    for (name, value) in fields {
        if let Some(value) = value {
            out.insert(name.to_owned(), value);
        }
    }
    Value::Object(out)
}

/// Whether an item starts or ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodexItemPhase {
    Started,
    Completed,
}

/// One saved item as the updates a live run reported for it.
pub fn codex_history_updates(item: &Value) -> Vec<SessionUpdate> {
    match text(item, "type") {
        Some("userMessage") => list(item, "content")
            .into_iter()
            .flatten()
            .filter(|part| text(part, "type") == Some("text"))
            .filter_map(|part| filled(part, "text").map(SessionUpdate::user_message))
            .collect(),
        Some("agentMessage") => filled(item, "text")
            .map(SessionUpdate::agent_message)
            .into_iter()
            .collect(),
        Some("reasoning") => list(item, "summary")
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|summary| !summary.is_empty())
            .map(SessionUpdate::agent_thought)
            .collect(),
        _ => [CodexItemPhase::Started, CodexItemPhase::Completed]
            .into_iter()
            .filter_map(|phase| codex_item_update(item, phase))
            .collect(),
    }
}

/// The ACP update for a Codex item starting or ending, or `None` for an item that is not a tool
/// call (messages and reasoning arrive as deltas; the user's own message and Codex's bookkeeping
/// are not reported). An item type Orrery does not know is reported as a generic tool call, never
/// dropped.
pub fn codex_item_update(item: &Value, phase: CodexItemPhase) -> Option<SessionUpdate> {
    let start = phase == CodexItemPhase::Started;
    let id = text(item, "id").unwrap_or_default();
    let started = |title: String, kind: &str| {
        ToolCallUpdate::new(id)
            .with_title(title)
            .with_kind(kind)
            .with_status("in_progress")
    };
    let ended = |status: &str| ToolCallUpdate::new(id).with_status(status);
    let status = item.get("status");
    let said = tool_status(status);
    let update = match text(item, "type").unwrap_or_default() {
        "userMessage" | "hookPrompt" | "agentMessage" | "reasoning" | "plan" | "contextCompaction" => return None,
        "commandExecution" => {
            if start {
                command_facts(item, ToolCallUpdate::new(id)).with_status("in_progress")
            } else {
                let output = text(item, "aggregatedOutput").unwrap_or_default();
                let declined = status.and_then(Value::as_str) == Some("declined");
                let ended = ended(said).with_raw_output(object([
                    ("exitCode", item.get("exitCode").cloned()),
                    ("output", Some(json!(output))),
                    ("declined", declined.then(|| json!(true))),
                ]));
                if output.is_empty() {
                    ended
                } else {
                    ended.with_content(vec![ToolCallContent::text(output)])
                }
            }
        }
        "fileChange" => {
            if start {
                let changes = list(item, "changes").map(Vec::as_slice).unwrap_or_default();
                started(FILE_CHANGE_TITLE.to_owned(), "edit")
                    .with_locations(changes.iter().map(|change| text(change, "path").unwrap_or_default()))
                    .with_raw_input(json!({ "changes": changes }))
                    .with_content(changes.iter().map(change_content).collect())
            } else {
                ended(said).with_raw_output(object([("status", status.cloned())]))
            }
        }
        "mcpToolCall" => {
            if start {
                let tool = |name| text(item, name).unwrap_or_default();
                started(format!("mcp__{}__{}", tool("server"), tool("tool")), "other")
                    .with_opt("rawInput", item.get("arguments").cloned())
            } else {
                let failed = item.get("error").filter(|error| truthy(error));
                ended(said).with_raw_output(match failed {
                    Some(error) => json!({ "error": error }),
                    None => item.get("result").cloned().unwrap_or(Value::Null),
                })
            }
        }
        "subAgentActivity" => {
            // A subagent Codex started for the turn, shown under the step as one call (#1183): Codex
            // reports each thing it did as an item of its own, all about the same subagent thread.
            let thread = text(item, "agentThreadId").unwrap_or_default();
            let call = ToolCallUpdate::new(format!("subagent:{thread}"));
            match (start, text(item, "kind")) {
                (true, Some("started")) => {
                    let path = text(item, "agentPath").unwrap_or_default();
                    call.with_title(format!("Codex subagent {path}"))
                        .with_kind("other")
                        .with_status("in_progress")
                        .with_raw_input(object([
                            ("agentPath", Some(json!(path))),
                            ("threadId", Some(json!(thread))),
                            ("model", item.get("model").cloned()),
                        ]))
                }
                (false, Some("completed")) => call.with_status("completed"),
                (false, Some("interrupted")) => call.with_status("failed"),
                _ => return None,
            }
        }
        "dynamicToolCall" => {
            if start {
                // One of Orrery's own tools (#1173), shown by its name; what it returned stays out of
                // the record (a read's contents are the file's).
                let tool = text(item, "tool").unwrap_or_default();
                let namespace = filled(item, "namespace");
                let read = namespace == Some("orrery") && tool == "read_file";
                started(
                    namespace.map_or_else(|| tool.to_owned(), |namespace| format!("{namespace}.{tool}")),
                    if read { "read" } else { "other" },
                )
            } else {
                ended(said)
            }
        }
        "functionCallOutput" => {
            // Only the pictures and recordings in it (#2536): what else a function returned, a link or
            // file id included, is not reported.
            if start {
                started("functionCallOutput".to_owned(), "other")
            } else {
                let parts = list(item, "output").map(Vec::as_slice).unwrap_or_default();
                let encoded = |url: Option<&str>| url.is_some_and(|url| regexp!(r"^data:", "i").test(url));
                let media = parts
                    .iter()
                    .filter(|part| encoded(text(part, "image_url")) || encoded(text(part, "audio_url")));
                let media: Vec<Value> = media.cloned().collect();
                ended("completed").with_opt("rawOutput", (!media.is_empty()).then_some(media))
            }
        }
        "imageGeneration" => {
            if start {
                started("imageGeneration".to_owned(), "other")
            } else {
                // Codex sends the picture in base64 without its type, or only a file id (#2536). The file it
                // saved is named by a path on the host, which is not read here.
                let ended = ended(if status.is_none() { "completed" } else { said });
                match filled(item, "result") {
                    Some(picture) => ended.with_content(vec![ToolCallContent::block(
                        json!({ "type": "image", "data": picture, "mimeType": "image/*" }),
                    )]),
                    None => ended,
                }
            }
        }
        "webSearch" => {
            if start {
                started("Web search".to_owned(), "fetch")
            } else {
                ended("completed")
            }
        }
        // Image views (only a path on the host, which is not read), review mode, sleep, and anything
        // newer: reported as what Codex calls it.
        other => {
            if start {
                started(other.to_owned(), "other")
            } else {
                ended(if status.is_none() { "completed" } else { said })
            }
        }
    };
    Some(if start {
        SessionUpdate::ToolCall(update)
    } else {
        SessionUpdate::ToolCallUpdate(update)
    })
}

/// What the subagent's own work is shown as: its call ids kept apart from the parent's, its title
/// naming it.
pub fn codex_subagent_update(update: SessionUpdate, thread_id: &str, path: &str) -> SessionUpdate {
    let shown = |call: ToolCallUpdate| {
        let title = call
            .title()
            .filter(|title| !title.is_empty())
            .map(|title| format!("{path}: {title}"));
        let id = format!("{thread_id}:{}", call.tool_call_id());
        call.with_id(id).with_opt("title", title).with_subagent(thread_id, path)
    };
    match update {
        SessionUpdate::ToolCall(call) => SessionUpdate::ToolCall(shown(call)),
        SessionUpdate::ToolCallUpdate(call) => SessionUpdate::ToolCallUpdate(shown(call)),
        other => other,
    }
}

/// The ask a person is shown for a subagent's call (#1183): the subagent named in its title and
/// first line. Only what is shown changes; Orrery's policy decides the call's effects as they are.
pub fn codex_subagent_review(
    review: RequestPermissionRequest,
    thread_id: &str,
    path: &str,
) -> RequestPermissionRequest {
    let call = review.tool_call;
    let title = format!("{path}: {}", call.title().unwrap_or_default());
    let mut content = vec![Value::from(ToolCallContent::text(format!(
        "Asked by Codex subagent {path}"
    )))];
    content.extend(call.content().into_iter().flatten().cloned());
    RequestPermissionRequest {
        tool_call: call
            .with_title(title)
            .with("content", content)
            .with_subagent(thread_id, path),
        ..review
    }
}

trait OfSubagent {
    /// `_meta: { ...(call._meta ?? {}), orrery: { subagent: { threadId, path } } }`.
    fn with_subagent(self, thread_id: &str, path: &str) -> Self;
}

impl OfSubagent for ToolCallUpdate {
    fn with_subagent(self, thread_id: &str, path: &str) -> Self {
        let mut meta = self.meta().cloned().unwrap_or_default();
        meta.insert(
            "orrery".to_owned(),
            json!({ "subagent": { "threadId": thread_id, "path": path } }),
        );
        self.with_meta(meta)
    }
}

/// `bash -lc 'cmd'` as `cmd`: the title the ACP route shows for a shell command.
pub fn strip_shell_prefix(command: &str) -> String {
    let Some(shell) = regexp!(r"^(?:\/(?:[^\s/]+\/)*)?(?:bash|zsh|sh)\s+(?:-[lc]+\s+)?").exec(command) else {
        return command.to_owned();
    };
    // The prefix starts the command, so its bytes are the command's first ones.
    let rest = &command[shell.text().len()..];
    if rest.starts_with('-') {
        return command.to_owned();
    }
    if regexp!(r"^'[^']*'$").test(rest) {
        return slice(rest, 1, Some(-1));
    }
    if regexp!(r#"^"(?:[^"\\]|\\[\s\S])*"$"#).test(rest) {
        return regexp!(r#"\\([$`"\\\n])"#, "g").replace_with(&slice(rest, 1, Some(-1)), |escaped| {
            match escaped.get(1) {
                Some("\n") | None => String::new(),
                Some(c) => c.to_owned(),
            }
        });
    }
    rest.to_owned()
}

/// Kind, title and input of a command, from Codex's own reading of it when that is a single
/// action (a file read, a search, a listing), as the ACP route reports them; any other command
/// is `execute`, titled by the command without its shell.
fn command_facts(item: &Value, call: ToolCallUpdate) -> ToolCallUpdate {
    let action = match list(item, "commandActions").map(Vec::as_slice) {
        Some([only]) => only,
        _ => &Value::Null,
    };
    let command = text(item, "command").unwrap_or_default();
    let raw_input = json!({ "command": command, "cwd": text(item, "cwd").unwrap_or_default() });
    let path = filled(action, "path");
    let (kind, title, location) = match text(action, "type") {
        Some("read") => {
            let path = text(action, "path").unwrap_or_default();
            ("read", format!("Read file '{path}'"), Some(path))
        }
        Some("search") => {
            let title = match (filled(action, "query"), path) {
                (Some(query), Some(path)) => format!("Search for '{query}' in {path}"),
                (Some(query), None) => format!("Search for '{query}'"),
                (None, Some(path)) => format!("Search in '{path}'"),
                (None, None) => "Search".to_owned(),
            };
            ("search", title, None)
        }
        Some("listFiles") => (
            "read",
            path.map_or_else(|| "List files".to_owned(), |path| format!("List files in '{path}'")),
            None,
        ),
        _ => ("execute", strip_shell_prefix(command), None),
    };
    let call = call.with_kind(kind).with_title(title);
    match location {
        Some(path) => call.with_locations([path]),
        None => call,
    }
    .with_raw_input(raw_input)
}

/// A file change as ACP content: a whole added or deleted file as a diff, an update as its patch
/// text.
fn change_content(change: &Value) -> ToolCallContent {
    let path = text(change, "path").unwrap_or_default();
    let diff = text(change, "diff").unwrap_or_default();
    match change.get("kind").and_then(|kind| text(kind, "type")) {
        Some("add") => ToolCallContent::diff(path, None, diff),
        Some("delete") => ToolCallContent::diff(path, Some(diff.to_owned()), ""),
        _ => ToolCallContent::text(diff),
    }
}

/// Codex's plan as an ACP plan. Checked by [`codex_plan_problem`] first.
pub fn codex_plan_update(plan: &Value) -> SessionUpdate {
    let entries = plan
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|step| {
            Some(PlanEntry {
                content: text(step, "step")?.to_owned(),
                priority: PlanEntryPriority::Medium,
                status: plan_status(step)?,
                meta: None,
            })
        })
        .collect();
    SessionUpdate::Plan(Plan { entries, meta: None })
}

fn plan_status(step: &Value) -> Option<PlanEntryStatus> {
    Some(match text(step, "status")? {
        "pending" => PlanEntryStatus::Pending,
        "inProgress" => PlanEntryStatus::InProgress,
        "completed" => PlanEntryStatus::Completed,
        _ => return None,
    })
}

/// What is wrong with an item Codex sent, against the pinned protocol, for the fields Orrery
/// reads; `None` when nothing is. Checked before [`codex_item_update`] reads nested fields, so a
/// malformed item ends the session as a protocol failure.
pub fn codex_item_problem(item: &Value) -> Option<String> {
    let kind = match (filled(item, "id"), text(item, "type")) {
        (Some(_), Some(kind)) => kind,
        _ => return Some("an item without an id and a type".to_owned()),
    };
    let string = |name: &str| text(item, name).is_some();
    let optional = |name: &str| nullable_string(item.get(name)).is_some();
    let status = item.get("status").is_none_or(Value::is_string);
    let every = |name: &str, check: fn(&Value) -> bool| list(item, name).is_some_and(|all| all.iter().all(check));
    let wrong = |ok: bool, why: &str| (!ok).then(|| why.to_owned());
    match kind {
        "agentMessage" => wrong(string("text"), "an agentMessage item without its text"),
        "userMessage" => wrong(
            every("content", |part| match text(part, "type") {
                Some("text") => text(part, "text").is_some(),
                Some(_) => true,
                None => false,
            }),
            "a userMessage item without its content",
        ),
        "reasoning" => wrong(
            every("summary", Value::is_string),
            "a reasoning item without its summary",
        ),
        "commandExecution" => {
            let Some(actions) = list(item, "commandActions").filter(|_| string("command") && string("cwd") && status)
            else {
                return Some("a commandExecution item without its command, cwd, actions or status".to_owned());
            };
            let exit_code = item
                .get("exitCode")
                .is_none_or(|code| code.is_null() || code.is_number());
            if !optional("aggregatedOutput") || !exit_code {
                return Some("a commandExecution item with a malformed output or exit code".to_owned());
            }
            actions.iter().find_map(action_problem).map(str::to_owned)
        }
        "fileChange" => {
            if !every("changes", |_| true) || !status {
                return Some("a fileChange item without its changes or status".to_owned());
            }
            wrong(
                every("changes", |change| {
                    text(change, "path").is_some()
                        && text(change, "diff").is_some()
                        && change.get("kind").is_some_and(|kind| text(kind, "type").is_some())
                }),
                "a file change without its path, kind or diff",
            )
        }
        "mcpToolCall" => wrong(
            string("server") && string("tool") && status,
            "an mcpToolCall item without its server, tool or status",
        ),
        "dynamicToolCall" => wrong(
            string("tool") && optional("namespace") && status,
            "a dynamicToolCall item without its tool or status",
        ),
        "subAgentActivity" => wrong(
            filled(item, "agentThreadId").is_some() && string("agentPath") && string("kind"),
            "a subAgentActivity item without its thread, path or kind",
        ),
        "enteredReviewMode" | "exitedReviewMode" => {
            (!string("review")).then(|| format!("an {kind} item without its review"))
        }
        _ => (!status).then(|| format!("a {kind} item with a malformed status")),
    }
}

fn action_problem(action: &Value) -> Option<&'static str> {
    let optional = |name: &str| nullable_string(action.get(name)).is_some();
    match text(action, "type") {
        None => Some("a command action without a type"),
        Some("read") if text(action, "path").is_none() => Some("a read command action without its path"),
        Some("listFiles") if !optional("path") => Some("a listFiles command action with a malformed path"),
        Some("search") if !(optional("path") && optional("query")) => {
            Some("a search command action with a malformed query or path")
        }
        Some(_) => None,
    }
}

/// What is wrong with a plan Codex sent, or `None`.
pub fn codex_plan_problem(plan: Option<&Value>) -> Option<&'static str> {
    let Some(steps) = plan.and_then(Value::as_array) else {
        return Some("a plan that is not a list");
    };
    let good = |step: &Value| text(step, "step").is_some() && plan_status(step).is_some();
    (!steps.iter().all(good)).then_some("a plan step without its text or a known status")
}

const TOKEN_FIELDS: [&str; 6] = [
    "totalTokens",
    "inputTokens",
    "cachedInputTokens",
    "cacheWriteInputTokens",
    "outputTokens",
    "reasoningOutputTokens",
];

/// What is wrong with token usage Codex sent, or `None`.
pub fn codex_token_usage_problem(usage: Option<&Value>) -> Option<&'static str> {
    let breakdown = |name: &str| {
        usage
            .and_then(|usage| usage.get(name))
            .is_some_and(|counts| TOKEN_FIELDS.iter().all(|f| counts.get(f).is_some_and(Value::is_number)))
    };
    if !breakdown("total") || !breakdown("last") {
        return Some("token usage without its total and last counts");
    }
    let window = usage.and_then(|usage| usage.get("modelContextWindow"));
    window
        .is_some_and(|window| !(window.is_null() || window.is_number()))
        .then_some("token usage with a malformed context window")
}

/// The thread's token totals as an ACP `usage_update`, in the shape the Claude route uses. Codex counts
/// the input its cache read and wrote within `inputTokens`, and gives no cost. A subagent's thread has
/// totals of its own that are not in these: `partial` says so. The usage is one
/// [`codex_token_usage_problem`] found nothing wrong with.
pub fn codex_usage_update(usage: &Value, partial: bool) -> SessionUpdate {
    let count = |of: &str, name: &str| {
        let counts = usage.get(of);
        counts.and_then(|counts| counts.get(name)?.as_f64()).unwrap_or_default()
    };
    let total = |name| count("total", name);
    let (read, written) = (total("cachedInputTokens"), total("cacheWriteInputTokens"));
    let mut tokens = json!({
        "input": number(total("inputTokens") - read - written),
        "cacheRead": number(read),
        "cacheCreation": number(written),
        "output": number(total("outputTokens")),
    });
    if partial {
        tokens["partial"] = Value::Bool(true);
    }
    SessionUpdate::UsageUpdate(UsageUpdate {
        used: count("last", "totalTokens"),
        size: usage
            .get("modelContextWindow")
            .and_then(Value::as_f64)
            .unwrap_or_default(),
        cost: None,
        meta: json!({ "orrery": { "tokens": tokens } }).as_object().cloned(),
    })
}

/// The hook events whose hook decides a call: a failure there leaves the call without its
/// decision (#1182).
const DECIDING_HOOK_EVENTS: [&str; 2] = ["preToolUse", "permissionRequest"];

/// A finished hook run from Codex's `hook/completed` (#1182), or `None` when it cannot be read.
pub fn codex_hook_run_report(params: &Value) -> Option<AgentReportInput> {
    let run = params.get("run")?;
    let event = text(run, "eventName")?;
    let status = match text(run, "status")? {
        "completed" => HookRunStatus::Completed,
        "failed" => HookRunStatus::Failed,
        "blocked" => HookRunStatus::Blocked,
        "stopped" => HookRunStatus::Stopped,
        _ => return None,
    };
    let said = |name| text(run, name).map(str::to_owned);
    Some(AgentReportInput {
        turn_id: text(params, "turnId").map(str::to_owned),
        report: AgentReport::HookRun {
            event: event.to_owned(),
            status,
            status_message: said("statusMessage"),
            handler: said("sourcePath"),
            duration_ms: run.get("durationMs").and_then(Value::as_f64).filter(|ms| *ms >= 0.0),
            possible_fail_open: DECIDING_HOOK_EVENTS.contains(&event)
                && matches!(status, HookRunStatus::Failed | HookRunStatus::Stopped),
        },
    })
}

/// One report per file of a change Codex applied (#1182).
pub fn codex_file_diff_reports(item: &Value, turn_id: Option<&str>) -> Vec<AgentReportInput> {
    list(item, "changes")
        .into_iter()
        .flatten()
        .filter_map(|change| {
            let change_kind = match change.get("kind").and_then(|kind| text(kind, "type"))? {
                "add" => FileDiffChange::Add,
                "delete" => FileDiffChange::Delete,
                "update" => FileDiffChange::Update,
                _ => return None,
            };
            Some(AgentReportInput {
                turn_id: turn_id.map(str::to_owned),
                report: AgentReport::FileDiff {
                    item_id: text(item, "id")?.to_owned(),
                    path: text(change, "path")?.to_owned(),
                    change: change_kind,
                    diff: text(change, "diff")?.to_owned(),
                },
            })
        })
        .collect()
}

/// What the model is told when a person declined an ask and wrote why (#1174).
pub fn decline_note(title: &str, note: &str) -> String {
    let mut out = "A person declined ".to_owned();
    if title.is_empty() {
        out.push_str("your request");
    } else {
        let _ = write!(out, "\"{title}\"");
    }
    let _ = write!(out, " and wrote this note: {note}");
    out
}
