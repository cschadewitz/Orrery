//! Orrery's peer tools at the agent's own permission gates (#376), as its memory tools are: the node's
//! collaboration grant stands in for the policy's default, so neither Claude Code's ask nor the pre-tool
//! hook puts a call to a person because of the default. A rule that matches still decides, and only a
//! tool the session was offered, on Orrery's `orrery-peers`, named exactly, is treated so.
//!
//! From packages/agents/test/peer-tool-permissions-376.test.ts.

use std::collections::HashSet;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_acp::acp_session::offered_tool_ask;
use orrery_base::{AbortSignal, Result};
use orrery_contracts::acp::ToolCallUpdate;
use orrery_contracts::agents::{
    LocalMcpCallContext, LocalMcpServer, LocalMcpServerInfo, LocalMcpTool, LocalMcpToolResult,
};
use orrery_guards::claude_pre_tool_hook::{
    ClaudeHookContext, ClaudePreToolFrame, ClaudePreToolReason, ClaudePreToolVerdict, check_claude_pre_tool,
    parse_claude_hook_context,
};
use orrery_guards::memory_tool_names::ORRERY_MEMORY_SERVER;
use orrery_guards::peer_tools::ORRERY_PEERS_SERVER;
use orrery_mcp::peer_tools_mcp::offered_orrery_peer_tools;
use orrery_model::{PermissionDecision, ToolKind};
use orrery_testkit::{TempWorkspace, local};
use serde_json::{Value, json};

use crate::common::typed;

struct Server {
    info: LocalMcpServerInfo,
    tools: Vec<LocalMcpTool>,
}

#[async_trait(?Send)]
impl LocalMcpServer for Server {
    fn name(&self) -> &str {
        &self.info.name
    }
    fn server_info(&self) -> &LocalMcpServerInfo {
        &self.info
    }
    fn tools(&self) -> &[LocalMcpTool] {
        &self.tools
    }
    async fn call(&self, _: &str, _: Value, _: AbortSignal, _: LocalMcpCallContext) -> Result<LocalMcpToolResult> {
        Ok(LocalMcpToolResult::text(""))
    }
}

fn server(name: &str, tools: &[&str]) -> Rc<dyn LocalMcpServer> {
    let tool = |tool: &&str| LocalMcpTool {
        name: (*tool).to_owned(),
        description: (*tool).to_owned(),
        input_schema: typed(json!({ "type": "object" })),
    };
    Rc::new(Server {
        info: LocalMcpServerInfo {
            name: name.to_owned(),
            version: "0".to_owned(),
        },
        tools: tools.iter().map(tool).collect(),
    })
}

#[test]
fn names_the_peer_tools_on_orrerys_peer_server_and_nothing_else() {
    let servers = [
        server("orrery-peers", &["peers_list", "inbox_read", "something_else"]),
        server("other", &["peer_send"]),
    ];
    assert_eq!(offered_orrery_peer_tools(&servers), ["peers_list", "inbox_read"]);
    assert!(offered_orrery_peer_tools(&[]).is_empty());
}

#[test]
fn an_ask_is_for_the_offered_peer_tool_titled_and_named_as_the_claude_acp_adapter_names_it() {
    let call: ToolCallUpdate = typed(json!({
        "toolCallId": "t",
        "kind": "other",
        "title": "orrery-peers: inbox_read",
        "_meta": { "claudeCode": { "toolName": "mcp__orrery-peers__inbox_read" } },
    }));
    let offered = HashSet::from(["inbox_read".to_owned()]);
    assert_eq!(
        offered_tool_ask(&call, &offered, ORRERY_PEERS_SERVER),
        Some("orrery-peers: inbox_read")
    );
    // Nothing offered (the session was not served `orrery-peers`): not Orrery's tool.
    assert_eq!(offered_tool_ask(&call, &HashSet::new(), ORRERY_PEERS_SERVER), None);
    // The memory server's set never matches a peer tool.
    assert_eq!(offered_tool_ask(&call, &offered, ORRERY_MEMORY_SERVER), None);
}

fn context_json(dir: &TempWorkspace, extra: Value) -> Value {
    let mut context = json!({
        "version": 1,
        "agentId": "claude",
        "permissions": { "rules": [] },
        "permissionFiles": [dir.join("orrery.permissions.json")],
        "workspaceCwd": dir.path(),
    });
    for (key, value) in extra.as_object().expect("the rest of a context") {
        context[key] = value.clone();
    }
    context
}

fn context(dir: &TempWorkspace, extra: Value) -> ClaudeHookContext {
    parse_claude_hook_context(&context_json(dir, extra)).expect("a context")
}

async fn decided(context: &ClaudeHookContext, tool_name: &str) -> ClaudePreToolVerdict {
    let frame = ClaudePreToolFrame {
        tool_name: tool_name.to_owned(),
        tool_input: json!({}).as_object().cloned().expect("an object"),
        cwd: context.workspace_cwd.clone(),
        ..ClaudePreToolFrame::default()
    };
    check_claude_pre_tool(context, &frame).await.expect("a verdict")
}

#[test]
fn allows_an_offered_peer_tool_under_the_default_policy_and_decides_anything_else_as_any_mcp_tool() {
    local(async {
        let dir = TempWorkspace::new();
        let offered = context(&dir, json!({ "peerTools": ["peers_list"] }));
        let allowed = decided(&offered, "mcp__orrery-peers__peers_list").await;
        assert_eq!(allowed.decision, PermissionDecision::Allow);
        assert_eq!(allowed.tool_call.title, "orrery-peers: peers_list");
        assert_eq!(allowed.tool_call.kind, ToolKind::Other);

        let unoffered = context(&dir, json!({}));
        for (context, tool) in [
            (&offered, "mcp__orrery-peers__peer_send"),
            (&unoffered, "mcp__orrery-peers__peers_list"),
            (&offered, "mcp__other__peers_list"),
        ] {
            assert_eq!(decided(context, tool).await.decision, PermissionDecision::Ask, "{tool}");
        }
    });
}

#[test]
fn refuses_it_by_a_rule_that_denies_it_and_asks_by_a_rule_that_asks() {
    local(async {
        let dir = TempWorkspace::new();
        for decision in [PermissionDecision::Deny, PermissionDecision::Ask] {
            let rule = json!({
                "match": { "kind": "other", "titlePattern": "^orrery-peers: peers_list$" },
                "decision": decision,
            });
            let permissions = json!({ "default": "allow", "rules": [rule] });
            let context = context(&dir, json!({ "peerTools": ["peers_list"], "permissions": permissions }));
            let verdict = decided(&context, "mcp__orrery-peers__peers_list").await;
            assert_eq!(verdict.decision, decision);
            assert_eq!(verdict.reason, ClaudePreToolReason::Policy);
        }
    });
}

#[test]
fn reads_the_offered_peer_tools_from_its_context_and_only_orrerys_peer_tools() {
    let dir = TempWorkspace::new();
    let offered = context(&dir, json!({ "peerTools": ["peers_list", "inbox_ack"] }));
    assert_eq!(offered.peer_tools, ["peers_list", "inbox_ack"]);
    assert!(context(&dir, json!({})).peer_tools.is_empty());
    let error = parse_claude_hook_context(&context_json(&dir, json!({ "peerTools": ["memory_search"] })));
    assert!(error.expect_err("a refusal").to_string().contains("peer tools"));
}
