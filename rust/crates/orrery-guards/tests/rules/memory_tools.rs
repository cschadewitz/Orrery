//! Orrery's own memory tools at the pre-tool hook (#1398, #1401): the owner opted in to each before it
//! was offered, so the hook puts a call to one to nobody because of the policy's default. A rule that
//! denies one still refuses it, and only a tool the session was offered, named exactly, is treated so.
//!
//! Ported from packages/agents/test/memory-tool-permissions-1398.test.ts. What a session offers is
//! tested in orrery-mcp (`tests/offered_memory_tools.rs`), and the agent's own permission ask in
//! orrery-acp (`tests/it/offered_tool_ask.rs`).

use orrery_guards::claude_pre_tool_hook::{
    ClaudeHookContext, ClaudePreToolFrame, ClaudePreToolReason, ClaudePreToolVerdict, check_claude_pre_tool,
    parse_claude_hook_context,
};
use orrery_model::{PermissionDecision, ToolKind};

use crate::common::*;

const SEARCH: &str = "mcp__orrery-memory__memory_search";

/// A session's context, offered `memory_tools`.
fn context(dir: &Dir, memory_tools: &[&str], permissions: Value) -> ClaudeHookContext {
    ClaudeHookContext {
        agent_id: "claude".to_owned(),
        permissions: configured(permissions),
        permission_files: vec![dir.at("orrery.permissions.json")],
        workspace_cwd: dir.path().to_owned(),
        additional_directories: vec![],
        protected_paths: None,
        probe_key: None,
        telemetry: None,
        memory_tools: memory_tools.iter().map(|tool| (*tool).to_owned()).collect(),
        peer_tools: vec![],
    }
}

async fn verdict(context: &ClaudeHookContext, tool: &str) -> ClaudePreToolVerdict {
    let frame = ClaudePreToolFrame {
        tool_name: tool.to_owned(),
        tool_input: json!({ "query": "x" }).as_object().expect("an object").clone(),
        cwd: context.workspace_cwd.clone(),
        tool_use_id: None,
        session_id: None,
    };
    check_claude_pre_tool(context, &frame).await.expect("a verdict")
}

async fn decision(context: &ClaudeHookContext, tool: &str) -> PermissionDecision {
    verdict(context, tool).await.decision
}

/// A rule for `memory_search` and nothing else.
fn search_rule(decision: &str) -> Value {
    json!([{
        "match": { "kind": "other", "titlePattern": "^orrery-memory: memory_search$" },
        "decision": decision,
    }])
}

#[tokio::test]
async fn allows_an_offered_memory_tool_under_the_default_policy_which_asks_about_any_other_mcp_tool() {
    let dir = Dir::new();
    let offered = context(&dir, &["memory_search"], json!({ "rules": [] }));
    let allowed = verdict(&offered, SEARCH).await;
    assert_eq!(allowed.decision, Allow);
    assert_eq!(allowed.tool_call.title, "orrery-memory: memory_search");
    assert_eq!(allowed.tool_call.kind, ToolKind::Other);
    // Not offered: the same name is decided like any MCP tool.
    assert_eq!(decision(&offered, "mcp__orrery-memory__memory_mark").await, Ask);
    let none = context(&dir, &[], json!({ "rules": [] }));
    assert_eq!(decision(&none, SEARCH).await, Ask);
    assert_eq!(decision(&offered, "mcp__other__memory_search").await, Ask);
}

#[tokio::test]
async fn asks_about_it_when_a_rule_that_matches_it_asks_whatever_the_default() {
    let dir = Dir::new();
    for permissions in [
        json!({ "rules": search_rule("ask") }),
        json!({ "default": "allow", "rules": search_rule("ask") }),
        json!({ "default": "deny", "rules": search_rule("ask") }),
    ] {
        let asked = verdict(&context(&dir, &["memory_search"], permissions.clone()), SEARCH).await;
        assert_eq!(asked.decision, Ask, "{permissions}");
        assert_eq!(asked.reason, ClaudePreToolReason::Policy, "{permissions}");
    }
}

#[tokio::test]
async fn allows_it_under_an_explicit_default_deny_and_refuses_it_by_a_rule_that_denies_it() {
    let dir = Dir::new();
    let denying = json!({ "default": "deny", "rules": [] });
    assert_eq!(
        decision(&context(&dir, &["memory_search"], denying), SEARCH).await,
        Allow
    );
    let ruled = json!({ "rules": search_rule("deny") });
    let refused = verdict(&context(&dir, &["memory_search"], ruled), SEARCH).await;
    assert_eq!(refused.decision, Deny);
    assert_eq!(refused.reason, ClaudePreToolReason::Policy);
}

#[test]
fn reads_the_offered_tools_from_its_context_and_only_orrerys_memory_tools() {
    let dir = Dir::new();
    let read = |memory_tools: Option<Value>| {
        let mut raw = json!({
            "version": 1, "agentId": "a", "permissions": { "rules": [] }, "permissionFiles": [],
            "workspaceCwd": dir.path(),
        });
        if let Some(tools) = memory_tools {
            raw["memoryTools"] = tools;
        }
        parse_claude_hook_context(&raw).map(|context| context.memory_tools)
    };
    let both = read(Some(json!(["memory_search", "memory_mark"]))).expect("a context");
    assert_eq!(both, ["memory_search", "memory_mark"]);
    // The TypeScript leaves the field out; here none are offered.
    assert!(read(None).expect("a context").is_empty());
    let refused = read(Some(json!(["Bash"]))).expect_err("refused").to_string();
    assert!(refused.contains("memory tools"), "{refused}");
    read(Some(json!("memory_search"))).expect_err("refused");
}
