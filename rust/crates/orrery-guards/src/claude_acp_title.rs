//! The title Claude's ACP adapter gives a tool call, reproduced from the tool's name and input
//! (#1119 review). A typed `titlePattern` rule is written against the title an ACP ask carries,
//! so a call that reaches Orrery another way (the Claude Agent SDK's `canUseTool` and hooks) must be
//! matched against that same text, or switching routes could slip past a title-based deny.
//!
//! Reproduced exactly for the tools whose adapter title depends only on the input and the
//! session's cwd, as `@agentclientprotocol/claude-agent-acp` 0.109.1 writes it (its
//! `tool-calls/reporters`): Bash and PowerShell, Read, Write, Edit, WebFetch, WebSearch, and
//! every tool its generic reporter titles (MCP tools as `server: tool`, an unknown tool by its
//! name). For any other tool, or input of a type the adapter would turn into text in its own
//! way, this returns `None` and the caller keeps the call restricted (`PolicyCall.approximate`).

use orrery_base::JsonObject;
use orrery_base::node_path as path;
use orrery_js::number;
use serde_json::Value;

/// The tools the adapter has its own reporter for; every other name gets the generic one.
const ADAPTER_REPORTED: &[&str] = &[
    "Agent",
    "Task",
    "Bash",
    "PowerShell",
    "Read",
    "Write",
    "Edit",
    "NotebookEdit",
    "Glob",
    "Grep",
    "WebFetch",
    "WebSearch",
    "TodoWrite",
    "TaskCreate",
    "TaskUpdate",
    "TaskList",
    "TaskGet",
    "ReportFindings",
    "EnterPlanMode",
    "ExitPlanMode",
    "AskUserQuestion",
    "Skill",
    "SendMessage",
    "TaskStop",
    "ListAgents",
    "Monitor",
];

/// Names Orrery's own Claude mapping (`claude_tool_call`) reads differently from the adapter's generic
/// reporter: for these the two routes would not describe the call alike, so no title is claimed.
const MAPPED_DIFFERENTLY: &[&str] = &["MultiEdit", "apply_patch", "view_image", "Other"];

/// The adapter's `inputString`: a non-empty string field.
fn input_string<'a>(input: &'a JsonObject, key: &str) -> Option<&'a str> {
    input.get(key)?.as_str().filter(|text| !text.is_empty())
}

/// The adapter's `toDisplayPath`: workspace-relative inside the cwd, as written outside it.
fn to_display_path(file: &str, cwd: &str) -> String {
    if cwd.is_empty() {
        return file.to_owned();
    }
    let resolved_cwd = path::resolve(&[cwd]);
    let resolved_file = path::resolve(&[file]);
    if resolved_file == resolved_cwd || resolved_file.starts_with(&format!("{resolved_cwd}{}", path::SEP)) {
        path::relative(&resolved_cwd, &resolved_file)
    } else {
        file.to_owned()
    }
}

/// Claude Code's split of `mcp__<server>__<tool>`, as the adapter does it.
fn mcp_tool_name(name: &str) -> Option<(&str, &str)> {
    name.strip_prefix("mcp__")?
        .split_once("__")
        .filter(|(server, tool)| !server.is_empty() && !tool.is_empty())
}

/// A field that is absent, or a number: the only inputs whose adapter text is certain.
fn optional_number(input: &JsonObject, key: &str) -> Result<Option<f64>, Uncertain> {
    match input.get(key) {
        None => Ok(None),
        Some(value) => value
            .as_f64()
            .filter(|number| number.is_finite())
            .map(Some)
            .ok_or(Uncertain),
    }
}

/// A field that is absent, or a string.
fn optional_string<'a>(input: &'a JsonObject, key: &str) -> Result<Option<&'a str>, Uncertain> {
    match input.get(key) {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(Uncertain),
    }
}

struct Uncertain;

/// The adapter's title for this call, or `None` when it cannot be reproduced with certainty.
pub fn claude_acp_title(tool_name: &str, input: &JsonObject, cwd: &str) -> Option<String> {
    title(tool_name, input, cwd).ok()
}

fn title(tool_name: &str, input: &JsonObject, cwd: &str) -> Result<String, Uncertain> {
    let nonzero = |value: Option<f64>| value.filter(|number| *number != 0.0);
    Ok(match tool_name {
        "Bash" | "PowerShell" => input_string(input, "command").unwrap_or("Terminal").to_owned(),
        "Read" => {
            let offset = optional_number(input, "offset")?;
            let limit = optional_number(input, "limit")?;
            let file = input_string(input, "file_path").map_or_else(|| "File".to_owned(), |f| to_display_path(f, cwd));
            let range = if let Some(limit) = limit.filter(|limit| *limit > 0.0) {
                let from = offset.unwrap_or(1.0);
                format!(
                    " ({} - {})",
                    number::to_string(from),
                    number::to_string(from + limit - 1.0)
                )
            } else if let Some(offset) = nonzero(offset) {
                format!(" (from line {})", number::to_string(offset))
            } else {
                String::new()
            };
            format!("Read {file}{range}")
        }
        // The adapter also takes `path` for the file; Orrery's mapping places the call by `file_path`.
        "Write" => match input.get("file_path").and_then(Value::as_str) {
            None => return Err(Uncertain),
            Some("") => "Preparing file…".to_owned(),
            Some(file) => format!("Write {}", to_display_path(file, cwd)),
        },
        "Edit" => match input_string(input, "file_path") {
            Some(file) => format!("Edit {}", to_display_path(file, cwd)),
            None => "Edit".to_owned(),
        },
        "WebFetch" => {
            let url = optional_string(input, "url")?;
            let offset = optional_number(input, "offset")?;
            match (url.filter(|url| !url.is_empty()), nonzero(offset)) {
                (Some(url), Some(offset)) => format!("Fetch {url} (from char {})", number::to_string(offset)),
                (Some(url), None) => format!("Fetch {url}"),
                (None, _) => "Fetch".to_owned(),
            }
        }
        "WebSearch" => match optional_string(input, "query")?.filter(|query| !query.is_empty()) {
            Some(query) => format!("Search \"{query}\""),
            None => "Web search".to_owned(),
        },
        name if ADAPTER_REPORTED.contains(&name) || MAPPED_DIFFERENTLY.contains(&name) => return Err(Uncertain),
        name => match mcp_tool_name(name) {
            Some((server, tool)) => format!("{server}: {tool}"),
            None if name.is_empty() => "Unknown Tool".to_owned(),
            None => name.to_owned(),
        },
    })
}
