//! The scripted agent's MCP over ACP (#376): it advertises `mcpCapabilities.acp` when asked, and makes
//! the playbook's tool calls on the servers Orrery declared, with placeholders filled from earlier
//! answers, logging each call and its outcome.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortController, AbortSignal, JsonObject, Result};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{
    AgentSession, LocalMcpCallContext, LocalMcpServer, LocalMcpServerInfo, LocalMcpTool, LocalMcpToolResult,
    PromptOptions, RelayMcpServers,
};
use orrery_js::json::{parse, stringify};
use orrery_testkit::scripted_agent::ScriptedAgent;
use orrery_testkit::{TempWorkspace, assert_includes, local, until};
use serde_json::{Value, json};

use super::{asking_for, policy};
use crate::common::{Here, open, options, turn};

const BOB: &str = "ppt_0000000000000000000000000B";
const MSG: &str = "msg_00000000000000000000000001";

/// A stand-in `orrery-peers` server: answers each tool with fixed JSON and records the calls. `refuse`
/// answers with a tool error (`isError`); `inbox_wait` blocks until its request ends.
struct Peers {
    info: LocalMcpServerInfo,
    tools: Vec<LocalMcpTool>,
    calls: RefCell<Vec<Value>>,
    /// What bob does at each `peers_list`, in turn; the last stays. With none his presence is not said.
    presences: RefCell<Vec<&'static str>>,
    aborted: Cell<bool>,
}

impl Peers {
    fn new() -> Rc<Self> {
        let tools = [
            "peers_list",
            "peer_send",
            "inbox_read",
            "inbox_ack",
            "refuse",
            "inbox_wait",
        ];
        Rc::new(Peers {
            info: LocalMcpServerInfo {
                name: "orrery-peers".to_owned(),
                version: "1".to_owned(),
            },
            tools: tools
                .map(|name| LocalMcpTool {
                    name: name.to_owned(),
                    description: name.to_owned(),
                    input_schema: JsonObject::from_iter([("type".to_owned(), "object".into())]),
                })
                .into(),
            calls: RefCell::default(),
            presences: RefCell::default(),
            aborted: Cell::default(),
        })
    }

    /// The tools called so far.
    fn called(&self) -> Vec<String> {
        let calls = self.calls.borrow();
        calls
            .iter()
            .map(|call| call["tool"].as_str().unwrap().to_owned())
            .collect()
    }
}

#[async_trait(?Send)]
impl LocalMcpServer for Peers {
    fn name(&self) -> &str {
        "orrery-peers"
    }
    fn server_info(&self) -> &LocalMcpServerInfo {
        &self.info
    }
    fn tools(&self) -> &[LocalMcpTool] {
        &self.tools
    }
    async fn call(
        &self,
        tool: &str,
        args: Value,
        signal: AbortSignal,
        _: LocalMcpCallContext,
    ) -> Result<LocalMcpToolResult> {
        self.calls.borrow_mut().push(json!({ "tool": tool, "args": args }));
        let answer = match tool {
            "peers_list" => {
                let mut bob = json!({ "id": BOB, "label": "bob", "receives": true });
                let mut presences = self.presences.borrow_mut();
                if let Some(now) = presences.first() {
                    bob["presence"] = (*now).into();
                }
                if presences.len() > 1 {
                    presences.remove(0);
                }
                json!({ "peers": [bob] })
            }
            "peer_send" => json!({
                "message_id": MSG,
                "accepted": true,
                "replayed": false,
                "recipients": 1,
                "expires_at": "2026-12-10T00:00:00Z",
            }),
            "inbox_read" => json!({
                "notice": "n",
                "messages": [{ "message_id": MSG, "body": "hi" }],
                "remaining": 0,
            }),
            "inbox_ack" => json!({ "acknowledged": [MSG], "not_acknowledged": [] }),
            "refuse" => json!({ "code": "PEER_DENIED" }),
            _ => {
                signal.wait().await;
                self.aborted.set(true);
                json!({ "outcome": "timeout" })
            }
        };
        let mut result = LocalMcpToolResult::text(stringify(&answer));
        result.is_error = (tool == "refuse").then_some(true);
        Ok(result)
    }
}

struct Opened {
    dir: TempWorkspace,
    peers: Rc<Peers>,
    session: Rc<dyn AgentSession>,
}

impl Opened {
    async fn with(playbook: Value) -> Self {
        Self::of(ScriptedAgent::new(playbook)).await
    }

    async fn of(agent: ScriptedAgent) -> Self {
        let (dir, peers) = (TempWorkspace::new(), Peers::new());
        let agent = ScriptedAgent {
            prompt_log: Some(dir.join("prompts.jsonl")),
            permissions: policy("allow"),
            ..agent
        };
        let mut options = options(&Here::new(), agent.spec());
        options.cwd = dir.path().to_str().unwrap().to_owned();
        options.relay_mcp_servers = Some(RelayMcpServers::Always(true));
        options.local_mcp_servers = Some(vec![peers.clone()]);
        let session = open(options).await;
        Opened { dir, peers, session }
    }

    async fn prompt(&self, text: &str) -> StopReason {
        let turn = self.session.prompt(text.into(), PromptOptions::default()).await;
        turn.unwrap().stop_reason
    }

    /// The calls in the prompt log.
    fn logged(&self) -> Vec<Value> {
        let log = self.dir.read("prompts.jsonl");
        let lines = log.lines().map(|line| parse(line).unwrap());
        lines
            .filter_map(|mut line| line.get_mut("mcpCall").map(Value::take))
            .collect()
    }

    fn file(&self, name: &str) -> String {
        self.dir.join(name).to_str().unwrap().to_owned()
    }
}

#[test]
fn calls_the_declared_servers_tools_in_order_filling_placeholders_from_earlier_answers() {
    local(async {
        let t = Opened::with(json!({
            "mcpOverAcp": true,
            "mcpTrace": "full",
            "turnCalls": [[
                { "tool": "peers_list" },
                { "tool": "peer_send", "arguments": { "to": ["{peer:bob}"], "body": "hello {peer:bob}" } },
                { "tool": "inbox_read" },
                { "tool": "inbox_ack", "arguments": { "message_ids": "{received}" } },
            ]],
        }))
        .await;
        t.prompt("work").await;
        assert_eq!(
            *t.peers.calls.borrow(),
            [
                json!({ "tool": "peers_list", "args": {} }),
                json!({ "tool": "peer_send", "args": { "to": [BOB], "body": format!("hello {BOB}") } }),
                json!({ "tool": "inbox_read", "args": {} }),
                json!({ "tool": "inbox_ack", "args": { "message_ids": [MSG] } }),
            ]
        );
        let log = t.logged();
        let tools: Vec<_> = log.iter().map(|call| call["tool"].as_str().unwrap()).collect();
        assert_eq!(tools, ["peers_list", "peer_send", "inbox_read", "inbox_ack"]);
        assert_eq!(log[1]["server"], "orrery-peers");
        assert_includes(&log[1]["json"], json!({ "message_id": MSG, "accepted": true }));
        t.session.close().await.unwrap();
    });
}

#[test]
fn asks_peers_list_again_until_the_peer_it_waits_for_has_the_presence_it_waits_for() {
    local(async {
        let t = Opened::with(json!({
            "mcpOverAcp": true,
            "turnCalls": [[
                { "tool": "peers_list", "untilPeer": "bob", "untilPresence": "listening" },
                { "tool": "peer_send", "arguments": { "to": ["{peer:bob}"], "body": "hello {peer:bob}" } },
            ]],
        }))
        .await;
        *t.peers.presences.borrow_mut() = vec!["disconnected", "busy", "listening"];
        t.prompt("work").await;
        assert_eq!(
            t.peers.called(),
            ["peers_list", "peers_list", "peers_list", "peer_send"]
        );
        t.session.close().await.unwrap();
    });
}

#[test]
fn makes_the_next_lists_calls_on_the_next_turn_and_none_after_the_last() {
    local(async {
        let calls = json!([[{ "tool": "peers_list" }], [{ "tool": "inbox_read" }]]);
        let t = Opened::with(json!({ "mcpOverAcp": true, "turnCalls": calls })).await;
        for text in ["one", "two", "three"] {
            t.prompt(text).await;
        }
        assert_eq!(t.peers.called(), ["peers_list", "inbox_read"]);
        t.session.close().await.unwrap();
    });
}

#[test]
fn without_mcp_over_acp_it_is_given_no_server_and_logs_each_call_as_not_declared() {
    local(async {
        let t = Opened::with(json!({ "turnCalls": [[{ "tool": "peers_list" }]] })).await;
        t.prompt("work").await;
        assert_eq!(t.peers.called(), [""; 0]);
        assert_eq!(
            t.logged(),
            [json!({
                "server": "orrery-peers",
                "tool": "peers_list",
                "argumentNames": [],
                "outcome": "error",
                "notDeclared": true,
                "answerBytes": 0,
            })]
        );
        t.session.close().await.unwrap();
    });
}

#[test]
fn ends_the_turn_at_a_failed_turn_level_call_that_says_stop_on_error_with_no_deliverable_after_it() {
    local(async {
        let calls = json!([[{ "tool": "no_such_tool", "stopOnError": true }, { "tool": "peers_list" }]]);
        let t = Opened::with(json!({ "mcpOverAcp": true, "turnCalls": calls })).await;
        let out = t.file("out.md");
        assert_eq!(t.prompt(&asking_for([("note", &*out)])).await, StopReason::EndTurn);
        assert_eq!(t.peers.called(), [""; 0]);
        let log = t.logged();
        assert_eq!(log.len(), 1);
        assert_includes(&log[0], json!({ "tool": "no_such_tool", "outcome": "error" }));
        assert!(!std::path::Path::new(&out).exists());
        t.session.close().await.unwrap();
    });
}

#[test]
fn keeps_argument_values_and_answers_out_of_the_ordinary_trace_errors_included() {
    local(async {
        const CANARY: &str = "canary-value-not-a-secret-1914";
        let t = Opened::with(json!({
            "mcpOverAcp": true,
            "vars": { "TOKENISH": CANARY },
            "turnCalls": [[
                { "tool": "peer_send", "arguments": { "to": ["x"], "body": "{var:TOKENISH}" } },
                { "tool": "no_such_tool", "arguments": { "body": "{var:TOKENISH}" } },
                { "server": "undeclared", "tool": "t", "arguments": { "body": "{var:TOKENISH}" } },
            ]],
        }))
        .await;
        t.prompt("work").await;
        // The value went to the server: it is the call's argument.
        let sent = json!({ "tool": "peer_send", "args": { "to": ["x"], "body": CANARY } });
        assert_eq!(t.peers.calls.borrow()[0], sent);
        assert!(!t.dir.read("prompts.jsonl").contains(CANARY));
        let said: Vec<_> = t
            .logged()
            .iter()
            .map(|call| json!([call["tool"], call["outcome"], call["argumentNames"]]))
            .collect();
        assert_eq!(
            said,
            [
                json!(["peer_send", "ok", ["body", "to"]]),
                json!(["no_such_tool", "error", ["body"]]),
                json!(["t", "error", ["body"]]),
            ]
        );
        t.session.close().await.unwrap();
    });
}

#[test]
fn advertises_mcp_over_acp_when_the_spec_says_so_whatever_the_playbook_says() {
    local(async {
        let t = Opened::of(ScriptedAgent {
            mcp_over_acp: true,
            ..ScriptedAgent::new(json!({ "turnCalls": [[{ "tool": "peers_list" }]] }))
        })
        .await;
        t.prompt("work").await;
        assert_eq!(t.peers.called(), ["peers_list"]);
        t.session.close().await.unwrap();
    });
}

#[test]
fn fills_received_inside_a_nested_array_and_logs_placeholders_that_found_nothing() {
    local(async {
        let t = Opened::with(json!({
            "mcpOverAcp": true,
            "turnCalls": [[
                { "tool": "inbox_read" },
                { "tool": "inbox_ack", "arguments": { "message_ids": ["msg_first", "{received}"] } },
                { "tool": "peer_send", "arguments": { "to": ["{peer:carol}"], "body": "{var:MISSING}" } },
            ]],
        }))
        .await;
        t.prompt("work").await;
        let unknown = json!({ "to": ["unknown-peer:carol"], "body": "unknown-var:MISSING" });
        assert_eq!(
            t.peers.calls.borrow()[1..],
            [
                json!({ "tool": "inbox_ack", "args": { "message_ids": ["msg_first", MSG] } }),
                json!({ "tool": "peer_send", "args": unknown }),
            ]
        );
        let log = t.logged();
        assert_eq!(log[1].get("unresolved"), None);
        assert_eq!(log[2]["tool"], "peer_send");
        assert_eq!(log[2]["unresolved"], json!(["peer:carol", "var:MISSING"]));
        t.session.close().await.unwrap();
    });
}

#[test]
fn makes_a_deliverables_own_calls_before_writing_it_and_skips_the_write_after_a_stop_on_error_tool_error() {
    local(async {
        let t = Opened::with(json!({
            "mcpOverAcp": true,
            "kinds": {
                "kept": [{ "mcpCalls": [{ "tool": "peers_list" }] }],
                "refused": [{ "mcpCalls": [{ "tool": "refuse", "stopOnError": true }, { "tool": "peers_list" }] }],
            },
        }))
        .await;
        let (kept, refused) = (t.file("kept.md"), t.file("refused.md"));
        let prompt = asking_for([("kept", &*kept), ("refused", &*refused)]);
        assert_eq!(t.prompt(&prompt).await, StopReason::EndTurn);
        assert_eq!(t.peers.called(), ["peers_list", "refuse"]);
        assert!(t.dir.read("kept.md").contains("kept"));
        assert!(!std::path::Path::new(&refused).exists());
        let said: Vec<_> = t
            .logged()
            .iter()
            .map(|call| json!([call["tool"], call["outcome"]]))
            .collect();
        assert_eq!(said, [json!(["peers_list", "ok"]), json!(["refuse", "is-error"])]);
        t.session.close().await.unwrap();
    });
}

#[test]
fn a_cancel_aborts_the_tool_call_in_flight_and_ends_the_turn_as_cancelled() {
    local(async {
        let calls = json!([[{ "tool": "inbox_wait" }, { "tool": "peers_list" }]]);
        let t = Opened::with(json!({ "mcpOverAcp": true, "turnCalls": calls })).await;
        let controller = AbortController::new();
        let options = PromptOptions {
            signal: Some(controller.signal()),
            ..PromptOptions::default()
        };
        let turn = turn(&t.session, "work", options);
        until(|| t.peers.called().len() == 1).await;
        controller.abort("stop");
        assert_eq!(turn.await.unwrap().unwrap().stop_reason, StopReason::Cancelled);
        until(|| t.peers.aborted.get()).await;
        assert_eq!(t.peers.called(), ["inbox_wait"]);
        t.session.close().await.unwrap();
    });
}

#[test]
fn fills_var_only_from_the_playbooks_vars_never_the_process_environment() {
    local(async {
        // `PATH` is set in every test process.
        assert!(std::env::var_os("PATH").is_some());
        let body = json!({ "body": "{var:PATH} {env:HOME}" });
        let calls = json!([[{ "tool": "peer_send", "arguments": body }]]);
        let t = Opened::with(json!({ "mcpOverAcp": true, "turnCalls": calls })).await;
        t.prompt("work").await;
        let sent = json!({ "body": "unknown-var:PATH {env:HOME}" });
        assert_eq!(t.peers.calls.borrow()[0]["args"], sent);
        t.session.close().await.unwrap();
    });
}
