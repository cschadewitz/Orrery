//! Which permission asks are for one of Orrery's own memory tools (#1398, #1401): Claude Code asks for
//! an MCP tool before it calls it, and only a tool the session was offered, named exactly, is taken as
//! one.
//!
//! Ported from packages/agents/test/memory-tool-permissions-1398.test.ts. What a session offers is
//! tested in orrery-mcp (`tests/offered_memory_tools.rs`), and the pre-tool hook in orrery-guards
//! (`tests/rules/memory_tools.rs`).

use std::collections::HashSet;

use orrery_acp::acp_session::offered_tool_ask;
use orrery_contracts::acp::ToolCallUpdate;
use orrery_guards::memory_tool_names::ORRERY_MEMORY_SERVER;
use orrery_js::json as js;
use serde_json::{Value, json};

/// The title of an ask for `memory_search`, the one tool offered here, or `None` for any other ask.
fn taken_as(kind: &str, title: &str, claude_code_name: Option<&str>) -> Option<String> {
    let mut call: Value = json!({ "toolCallId": "t", "kind": kind, "title": title });
    if let Some(name) = claude_code_name {
        call["_meta"] = json!({ "claudeCode": { "toolName": name } });
    }
    let call: ToolCallUpdate = js::from_value(call).unwrap();
    let offered = HashSet::from(["memory_search".to_owned()]);
    offered_tool_ask(&call, &offered, ORRERY_MEMORY_SERVER).map(str::to_owned)
}

const SEARCH: &str = "orrery-memory: memory_search";
const SEARCH_NAME: Option<&str> = Some("mcp__orrery-memory__memory_search");

#[test]
fn is_the_offered_tool_titled_and_named_as_the_claude_acp_adapter_names_it() {
    // The title holds the tool: `<server>: <tool>`.
    assert_eq!(taken_as("other", SEARCH, SEARCH_NAME).as_deref(), Some(SEARCH));
}

#[test]
fn is_not_an_ask_of_another_kind() {
    assert_eq!(taken_as("execute", SEARCH, SEARCH_NAME), None);
}

#[test]
fn is_not_an_ask_without_a_claude_code_name() {
    assert_eq!(taken_as("other", SEARCH, None), None);
}

#[test]
fn is_not_an_ask_with_another_claude_code_name() {
    assert_eq!(taken_as("other", SEARCH, Some("Bash")), None);
}

#[test]
fn is_not_an_ask_for_a_tool_that_was_not_offered() {
    let mark = "orrery-memory: memory_mark";
    assert_eq!(taken_as("other", mark, Some("mcp__orrery-memory__memory_mark")), None);
}

#[test]
fn is_not_an_ask_for_a_tool_of_another_server() {
    let title = "memory: memory_search";
    assert_eq!(taken_as("other", title, Some("mcp__memory__memory_search")), None);
}
