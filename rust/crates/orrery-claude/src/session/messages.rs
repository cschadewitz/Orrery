//! What goes to Claude Code as a prompt, and what its messages say in the words every other Orrery session
//! uses.

use std::collections::HashMap;

use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_contracts::acp::{
    ContentBlock, ContentChunk, Plan, PlanEntry, PlanEntryPriority, PlanEntryStatus, SessionUpdate, StopReason,
    ToolCallContent, ToolCallUpdate,
};
use orrery_contracts::agents::{PromptInput, TurnResult};
use orrery_js::json::stringify;
use serde_json::Value;

use crate::js::{items_of, text_of};
use crate::orrery_tools::{CLAUDE_ORRERY_PLAN, CLAUDE_ORRERY_READ};

const IMAGE_TYPES: [&str; 4] = ["image/jpeg", "image/png", "image/gif", "image/webp"];

/// An Orrery prompt as Claude message content: text, images, and text resources as text.
pub fn claude_content(input: PromptInput) -> Result<Vec<Value>> {
    let text = |text: String| json!({ "type": "text", "text": text });
    let unsupported = |what: String| {
        OrreryError::new(
            ErrorCode::NotSupported,
            format!("a Claude Agent SDK prompt cannot carry {what}"),
        )
    };
    input
        .into_blocks()
        .into_iter()
        .map(|block| match block {
            ContentBlock::Text(block) => Ok(text(block.text)),
            ContentBlock::Image(image) if !IMAGE_TYPES.contains(&image.mime_type.as_str()) => {
                Err(unsupported(format!("an image of type {}", image.mime_type)))
            }
            ContentBlock::Image(image) => Ok(json!({
                "type": "image",
                "source": { "type": "base64", "media_type": image.mime_type, "data": image.data },
            })),
            ContentBlock::ResourceLink(link) => Ok(text(format!("[{}]({})", link.name, link.uri))),
            other => Err(unsupported(format!("a {} block yet", other.kind()))),
        })
        .collect()
}

fn tool_kind(name: &str) -> &'static str {
    match name {
        "Read" | CLAUDE_ORRERY_READ => "read",
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => "edit",
        "Bash" => "execute",
        "Glob" | "Grep" => "search",
        "WebFetch" | "WebSearch" => "fetch",
        "TodoWrite" | CLAUDE_ORRERY_PLAN => "think",
        _ => "other",
    }
}

/// `value ? value : undefined`.
fn truthy(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| match value {
        Value::Null | Value::Bool(false) => false,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(text) => !text.is_empty(),
        _ => true,
    })
}

/// The ACP session updates one SDK message stands for. `tools` remembers tool names by id.
pub fn session_updates(m: &Value, tools: &mut HashMap<String, String>) -> Vec<SessionUpdate> {
    let content = m.get("message").and_then(|message| message.get("content"));
    let mut updates = Vec::new();
    match text_of(m.get("type")) {
        Some("assistant") => {
            for block in items_of(content) {
                let said = |key: &str| text_of(block.get(key)).filter(|text| !text.is_empty());
                match text_of(block.get("type")) {
                    Some("text") => updates
                        .extend(said("text").map(|text| SessionUpdate::AgentMessageChunk(ContentChunk::text(text)))),
                    Some("thinking") => updates.extend(
                        said("thinking").map(|text| SessionUpdate::AgentThoughtChunk(ContentChunk::text(text))),
                    ),
                    Some("tool_use") => tool_use(block, tools, &mut updates),
                    _ => {}
                }
            }
        }
        Some("user") => {
            for block in items_of(content) {
                let id =
                    text_of(block.get("tool_use_id")).filter(|_| text_of(block.get("type")) == Some("tool_result"));
                if let Some(id) = id.filter(|id| tools.contains_key(*id)) {
                    updates.push(tool_result(id, block));
                }
            }
        }
        _ => {}
    }
    updates
}

fn tool_use(block: &Value, tools: &mut HashMap<String, String>, updates: &mut Vec<SessionUpdate>) {
    let (Some(id), Some(name)) = (text_of(block.get("id")), text_of(block.get("name"))) else {
        return;
    };
    tools.insert(id.to_owned(), name.to_owned());
    let raw_input = truthy(block.get("input"));
    let path = raw_input
        .and_then(|input| text_of(input.get("file_path")))
        .filter(|path| !path.is_empty());
    let call = ToolCallUpdate::new(id)
        .with_title(name)
        .with_kind(tool_kind(name))
        .with_status("pending")
        .with_opt("rawInput", raw_input.cloned());
    updates.push(SessionUpdate::ToolCall(match path {
        Some(path) => call.with_locations([path]),
        None => call,
    }));
    if name == "TodoWrite"
        && let Some(entries) = plan_entries(raw_input)
    {
        updates.push(SessionUpdate::Plan(Plan { entries, meta: None }));
    }
}

fn tool_result(id: &str, block: &Value) -> SessionUpdate {
    let failed = block.get("is_error") == Some(&Value::Bool(true));
    let update = ToolCallUpdate::new(id).with_status(if failed { "failed" } else { "completed" });
    let content = tool_result_content(block.get("content"));
    SessionUpdate::ToolCallUpdate(if content.is_empty() {
        update
    } else {
        update.with_content(content)
    })
}

/// A tool result as ACP content: its text, joined where it is consecutive, and its pictures between (#2536).
/// A picture given by address or file id is only a note: nothing is fetched.
fn tool_result_content(result: Option<&Value>) -> Vec<ToolCallContent> {
    enum Block {
        Text(String),
        Image { data: String, media_type: String },
    }
    let mut blocks = Vec::new();
    let say = |blocks: &mut Vec<Block>, text: &str| match blocks.last_mut() {
        Some(Block::Text(last)) => {
            last.push('\n');
            last.push_str(text);
        }
        _ => blocks.push(Block::Text(text.to_owned())),
    };
    if let Some(text) = text_of(result) {
        say(&mut blocks, text);
    }
    for part in items_of(result) {
        match text_of(part.get("type")) {
            Some("text") => {
                if let Some(text) = text_of(part.get("text")) {
                    say(&mut blocks, text);
                }
            }
            Some("image") => {
                let source = |field: &str| text_of(part.get("source").and_then(|source| source.get(field)));
                match (source("data"), source("media_type")) {
                    (Some(data), Some(media_type)) => blocks.push(Block::Image {
                        data: data.to_owned(),
                        media_type: media_type.to_owned(),
                    }),
                    _ => say(&mut blocks, "[image]"),
                }
            }
            _ => {}
        }
    }
    let content = blocks.into_iter().filter_map(|block| match block {
        Block::Text(text) => (!text.is_empty()).then(|| ToolCallContent::text(text)),
        Block::Image { data, media_type } => Some(ToolCallContent::block(
            json!({ "type": "image", "data": data, "mimeType": media_type }),
        )),
    });
    content.collect()
}

fn plan_entries(input: Option<&Value>) -> Option<Vec<PlanEntry>> {
    let todos = input?.get("todos")?.as_array()?;
    let entry = |todo: &Value| {
        Some(PlanEntry {
            content: text_of(todo.get("content"))?.to_owned(),
            priority: PlanEntryPriority::Medium,
            status: match text_of(todo.get("status")) {
                Some("in_progress") => PlanEntryStatus::InProgress,
                Some("completed") => PlanEntryStatus::Completed,
                _ => PlanEntryStatus::Pending,
            },
            meta: None,
        })
    };
    Some(todos.iter().filter_map(entry).collect())
}

/// How a turn ended, from its `result` message: a stop reason, or an error with no CLI text. On a
/// session with an output schema (#1137, `typed`), a turn that ended normally carries Claude Code's
/// `structured_output` as `final_answer`, serialized as it came; the engine checks it.
pub(super) fn turn_outcome(
    m: &Value,
    cancelled: bool,
    duration_ms: i64,
    agent_id: &str,
    typed: bool,
) -> Result<TurnResult> {
    let result = |stop_reason| Ok(TurnResult::new(stop_reason, duration_ms));
    if cancelled {
        return result(StopReason::Cancelled);
    }
    let subtype = text_of(m.get("subtype")).unwrap_or_default();
    match subtype {
        "success" if truthy(m.get("is_error")).is_none() => {
            let stop_reason = match text_of(m.get("stop_reason")) {
                Some("max_tokens") => StopReason::MaxTokens,
                Some("refusal") => StopReason::Refusal,
                _ => StopReason::EndTurn,
            };
            // Only a turn that ended normally hands in an answer: one that came with a refusal or a
            // token limit is dropped, whatever it holds (#1137 review).
            let answers = typed && stop_reason == StopReason::EndTurn;
            Ok(TurnResult {
                final_answer: m.get("structured_output").filter(|_| answers).map(stringify),
                ..TurnResult::new(stop_reason, duration_ms)
            })
        }
        "error_max_turns" => result(StopReason::MaxTurnRequests),
        // Claude Code checks the answer itself and asks Claude again a few times before it gives up.
        "error_max_structured_output_retries" => Err(OrreryError::new(
            ErrorCode::ArtifactInvalid,
            format!(
                "agent {agent_id}: Claude gave no answer matching the step's output schema within Claude Code's own \
                 retries"
            ),
        )
        .with_details(json!({ "agentId": agent_id, "subtype": subtype }))),
        _ => Err(OrreryError::new(
            ErrorCode::AgentProtocol,
            format!(
                "agent {agent_id}: Claude ended the turn with an error ({})",
                if subtype == "success" {
                    "Claude Code did not say which"
                } else {
                    subtype
                }
            ),
        )
        .with_details(json!({ "agentId": agent_id, "subtype": subtype }))),
    }
}
