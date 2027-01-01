//! Which of a session's own tools count as Orrery's memory tools (#1398, #1401), and which of them a
//! route that answers them in process is given (#1815).
//!
//! Ported from packages/agents/test/memory-tool-permissions-1398.test.ts and
//! packages/agents/test/memory-tools-in-process-1815.test.ts. What the pre-tool hook does
//! with them is tested in orrery-guards (`tests/rules/memory_tools.rs`), and the agent's own permission
//! ask in orrery-acp (`tests/it/offered_tool_ask.rs`).

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Result, json};
use orrery_contracts::agents::{
    LocalMcpCallContext, LocalMcpServer, LocalMcpServerInfo, LocalMcpTool, LocalMcpToolResult,
};
use orrery_guards::peer_tool_policy::PeerToolPolicyRefusal;
use orrery_mcp::{in_process_memory_server, memory_tool_policy_refusal, offered_orrery_memory_tools};
use orrery_vectors::Answer;
use serde_json::Value;

/// A server of Orrery's own that offers `tools`.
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
        unreachable!()
    }
}

fn server(name: &str, tools: &[&str]) -> Rc<dyn LocalMcpServer> {
    let tool = |name: &&str| LocalMcpTool {
        name: (*name).to_owned(),
        description: (*name).to_owned(),
        input_schema: json!({ "type": "object" }).as_object().unwrap().clone(),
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
fn names_the_memory_tools_on_orrerys_memory_server_and_nothing_else() {
    let servers = [
        server("orrery-memory", &["memory_search", "memory_mark", "something_else"]),
        server("other", &["memory_propose"]),
    ];
    assert_eq!(offered_orrery_memory_tools(&servers), ["memory_search", "memory_mark"]);
    assert!(offered_orrery_memory_tools(&[]).is_empty());
}

#[test]
fn takes_only_orrerys_memory_tools_and_none_beside_a_configured_server_of_the_same_name() {
    let extra = server("orrery-memory", &["memory_search", "memory_mark", "other"]);
    let extra = std::slice::from_ref(&extra);
    let given = in_process_memory_server(extra, []).unwrap();
    let names: Vec<&str> = given.tools().iter().map(|tool| tool.name.as_str()).collect();
    assert_eq!(names, ["memory_search", "memory_mark"]);
    assert_eq!(given.name(), "orrery-memory");
    assert!(in_process_memory_server(extra, ["orrery-memory"]).is_none());
    assert!(in_process_memory_server(&[server("elsewhere", &["memory_search"])], []).is_none());
    assert!(in_process_memory_server(&[server("orrery-memory", &["other"])], []).is_none());
    assert!(in_process_memory_server(&[], []).is_none());
}

#[test]
fn has_the_typescripts_text_for_every_refusal_of_a_memory_tool() {
    use PeerToolPolicyRefusal as Refusal;
    orrery_vectors::load("mcp/memory-tools.policy").check(|_| {
        Answer::json(&json!({
            "no-turn": memory_tool_policy_refusal(Refusal::NoTurn),
            "failed": memory_tool_policy_refusal(Refusal::Failed),
            "denied": memory_tool_policy_refusal(Refusal::Denied),
            "protected": memory_tool_policy_refusal(Refusal::Protected),
            "declined": memory_tool_policy_refusal(Refusal::Declined),
            "no-answerer": memory_tool_policy_refusal(Refusal::NoAnswerer),
            "unanswered": memory_tool_policy_refusal(Refusal::Unanswered),
            "changed": memory_tool_policy_refusal(Refusal::Changed),
        }))
    });
}
