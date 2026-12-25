//! From packages/agents/test/mcp-relay-local-1398.test.ts: Orrery's own tools as local MCP servers
//! (#1398), answered in Orrery's process through the same relay a hooked session's configured servers use
//! (#704). Here a real ACP agent over stdio is given one. A call needs the live turn and is recorded;
//! Orrery's tool policy for agent tools does not decide it. A tool that fails or runs out of time answers
//! a tool error and the turn goes on. An agent that cannot take relayed servers just goes without them.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{AbortSignal, JsonObject, OrreryError, Result};
use orrery_contracts::acp::PermissionOptionKind;
use orrery_contracts::agents::{
    AgentSession, AskPermission, LocalMcpCallContext, LocalMcpServer, LocalMcpServerInfo, LocalMcpTool,
    LocalMcpToolResult, PromptOptions, RelayMcpServers,
};
use orrery_testkit::{TempWorkspace, local, until};
use serde_json::{Value, json};

use crate::common::{Here, node_agent, open, options, sleep};

type Calls = Rc<RefCell<Vec<Value>>>;

/// How a stand-in for one of Orrery's servers answers.
enum Kind {
    /// `memory_search` echoes, `slow` never answers, `boom` fails.
    Memory,
    /// Says which turn the call belongs to.
    Marks,
    /// `memory_mark` commits at once and lands late; `memory_propose` waits in line past its deadline.
    Writer,
}

struct Server {
    name: &'static str,
    info: LocalMcpServerInfo,
    tools: Vec<LocalMcpTool>,
    timeout_ms: u64,
    kind: Kind,
    calls: Calls,
}

impl Server {
    fn new(kind: Kind, calls: &Calls) -> Self {
        let (tools, timeout_ms) = match kind {
            Kind::Memory => (vec!["memory_search", "slow", "boom"], 400),
            Kind::Marks => (vec!["memory_mark"], 400),
            Kind::Writer => (vec!["memory_mark", "memory_propose"], 150),
        };
        Server {
            name: "orrery-memory",
            info: LocalMcpServerInfo {
                name: "orrery-memory".to_owned(),
                version: "1".to_owned(),
            },
            tools: tools
                .into_iter()
                .map(|name| LocalMcpTool {
                    name: name.to_owned(),
                    description: "A stand-in.".to_owned(),
                    input_schema: JsonObject::from_iter([("type".to_owned(), "object".into())]),
                })
                .collect(),
            timeout_ms,
            kind,
            calls: calls.clone(),
        }
    }
}

#[async_trait(?Send)]
impl LocalMcpServer for Server {
    fn name(&self) -> &str {
        self.name
    }
    fn server_info(&self) -> &LocalMcpServerInfo {
        &self.info
    }
    fn instructions(&self) -> Option<&str> {
        Some("Orrery's project memory.")
    }
    fn tools(&self) -> &[LocalMcpTool] {
        &self.tools
    }
    fn timeout_ms(&self) -> Option<u64> {
        Some(self.timeout_ms)
    }

    async fn call(
        &self,
        tool: &str,
        args: Value,
        signal: AbortSignal,
        context: LocalMcpCallContext,
    ) -> Result<LocalMcpToolResult> {
        let committing = || context.committing.as_ref().map_or(Ok(()), |committing| committing());
        match self.kind {
            Kind::Memory => {
                self.calls.borrow_mut().push(json!({ "tool": tool, "args": args }));
                match tool {
                    "slow" => {
                        signal.wait().await;
                        Err(OrreryError::plain("aborted"))
                    }
                    "boom" => Err(OrreryError::plain("the store is on fire")),
                    _ => Ok(LocalMcpToolResult::text(format!("found {args}"))),
                }
            }
            Kind::Marks => {
                let call = json!({ "tool": tool, "turnId": context.turn_id });
                self.calls.borrow_mut().push(call);
                Ok(LocalMcpToolResult::text("marked"))
            }
            Kind::Writer if tool == "memory_mark" => {
                committing()?;
                sleep(400).await;
                self.calls.borrow_mut().push("mark".into());
                Ok(LocalMcpToolResult::text("marked"))
            }
            Kind::Writer => {
                sleep(400).await;
                // The call has ended: this fails and nothing is written.
                committing()?;
                self.calls.borrow_mut().push("proposal".into());
                Ok(LocalMcpToolResult::text("proposed"))
            }
        }
    }
}

struct Setup {
    env: Vec<(&'static str, &'static str)>,
    relay: RelayMcpServers,
    servers: Vec<Server>,
    permissions: Value,
    ask_permission: Option<AskPermission>,
}

impl Setup {
    fn new(servers: Vec<Server>) -> Self {
        Setup {
            env: Vec::new(),
            relay: RelayMcpServers::Always(true),
            servers,
            permissions: json!({ "default": "allow", "rules": [] }),
            ask_permission: None,
        }
    }

    async fn open(self) -> Opened {
        let dir = TempWorkspace::new();
        let logs = ["seen.json", "results.json", "list.json"].map(|name| dir.join(name).to_str().unwrap().to_owned());
        let [seen, results, list] = &logs;
        let mut env = self.env;
        let given = [("SEEN_LOG", &**seen), ("RESULT_LOG", results), ("LIST_LOG", list)];
        let env: Vec<_> = given.into_iter().chain(env.drain(..)).collect();
        let spec = json!({ "permissions": self.permissions });
        let mut options = options(&Here::new(), node_agent("local", "local-servers", &env, spec));
        options.cwd = dir.path().to_str().unwrap().to_owned();
        options.handshake_timeout_ms = Some(10_000);
        options.relay_mcp_servers = Some(self.relay);
        let servers = self
            .servers
            .into_iter()
            .map(|server| Rc::new(server) as Rc<dyn LocalMcpServer>);
        options.local_mcp_servers = Some(servers.collect());
        options.ask_permission = self.ask_permission;
        let recorded: Rc<RefCell<Vec<(String, String)>>> = Rc::default();
        let record = recorded.clone();
        options.on_permission = Some(Rc::new(move |info| {
            record.borrow_mut().push((info.title, info.decision))
        }));
        Opened {
            session: open(options).await,
            dir,
            recorded,
        }
    }
}

struct Opened {
    session: Rc<dyn AgentSession>,
    dir: TempWorkspace,
    recorded: Rc<RefCell<Vec<(String, String)>>>,
}

fn json_in(file: &PathBuf) -> Option<Value> {
    orrery_js::json::parse(&std::fs::read_to_string(file).ok()?).ok()
}

impl Opened {
    async fn read(&self, name: &str) -> Value {
        let file = self.dir.join(name);
        until(|| json_in(&file).is_some()).await;
        json_in(&file).unwrap()
    }

    /// The servers `session/new` named.
    async fn given(&self) -> Value {
        self.read("seen.json").await["mcpServers"].clone()
    }

    /// What came of `calls` to every server, in one turn.
    async fn turn(&self, calls: &[Value]) -> Vec<Value> {
        let calls = Value::from(calls.to_vec()).to_string();
        self.session
            .prompt(calls.into(), PromptOptions::default())
            .await
            .unwrap();
        self.read("results.json").await.as_array().unwrap().clone()
    }

    fn decisions(&self) -> Vec<String> {
        self.recorded
            .borrow()
            .iter()
            .map(|(_, decision)| decision.clone())
            .collect()
    }

    async fn close(self) {
        self.session.close().await.unwrap();
    }
}

fn call(name: &str) -> Value {
    json!(["tools/call", { "name": name, "arguments": { "query": "lint" } }])
}

fn found() -> Value {
    json!({ "content": [{ "type": "text", "text": "found {\"query\":\"lint\"}" }] })
}

fn failed(text: &str) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": true })
}

#[track_caller]
fn refused(answer: &Value, why: &str) {
    let message = answer["acpError"]["message"].as_str();
    assert!(message.is_some_and(|message| message.contains(why)), "{answer}");
}

#[test]
fn are_declared_by_name_only_described_and_answered_in_the_turn_even_where_the_policy_denies_agent_tools() {
    local(async {
        let calls = Calls::default();
        let mut setup = Setup::new(vec![Server::new(Kind::Memory, &calls)]);
        // Orrery's own tool is not one of the agent's: the agent-tool policy does not decide it.
        setup.permissions = json!({ "default": "deny", "rules": [] });
        let opened = setup.open().await;
        let given = opened.given().await;
        assert!(given[0]["serverId"].is_string());
        let id = &given[0]["serverId"];
        assert_eq!(
            given,
            json!([{ "type": "acp", "name": "orrery-memory", "serverId": id }])
        );
        let listed = opened.read("list.json").await;
        assert_eq!(
            listed[0],
            json!({
                "supportedVersions": ["2026-07-28"],
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "orrery-memory", "version": "1" },
                "instructions": "Orrery's project memory.",
            })
        );
        let tools = listed[1]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap());
        assert_eq!(tools.collect::<Vec<_>>(), ["memory_search", "slow", "boom"]);
        assert_eq!(opened.turn(&[call("memory_search")]).await, [found()]);
        assert_eq!(
            *calls.borrow(),
            [json!({ "tool": "memory_search", "args": { "query": "lint" } })]
        );
        let recorded = ("orrery-memory: memory_search".to_owned(), "mcp:orrery".to_owned());
        assert_eq!(*opened.recorded.borrow(), [recorded]);
        opened.close().await;
    });
}

fn a_rule_on_memory_search(default: &str, decision: &str) -> Value {
    let search = json!({ "kind": "other", "titlePattern": "^orrery-memory: memory_search$" });
    json!({ "default": default, "rules": [{ "match": search, "decision": decision }] })
}

#[test]
fn lets_an_explicit_deny_rule_refuse_memory_search() {
    local(async {
        let calls = Calls::default();
        let mut setup = Setup::new(vec![Server::new(Kind::Memory, &calls)]);
        setup.permissions = a_rule_on_memory_search("allow", "deny");
        let opened = setup.open().await;
        refused(&opened.turn(&[call("memory_search")]).await[0], "denies it");
        assert!(calls.borrow().is_empty());
        assert_eq!(opened.decisions(), ["mcp:orrery:denied"]);
        opened.close().await;
    });
}

fn puts_memory_search_to_a_person(answer: PermissionOptionKind) {
    local(async move {
        let calls = Calls::default();
        let mut setup = Setup::new(vec![Server::new(Kind::Memory, &calls)]);
        // The default would let the opt-in decide; the matching rule asks instead.
        setup.permissions = a_rule_on_memory_search("deny", "ask");
        let asked: Rc<RefCell<Vec<String>>> = Rc::default();
        let told = asked.clone();
        setup.ask_permission = Some(Rc::new(move |request, _, _| {
            told.borrow_mut()
                .push(request.tool_call.title().unwrap_or_default().to_owned());
            let option = request.options.iter().find(|option| option.kind == answer);
            let option = option.map(|option| option.option_id.clone());
            Box::pin(async { Ok(option) })
        }));
        let opened = setup.open().await;
        let result = opened.turn(&[call("memory_search")]).await.remove(0);
        assert_eq!(*asked.borrow(), ["orrery-memory: memory_search"]);
        if answer == PermissionOptionKind::AllowOnce {
            assert_eq!(result, found());
            assert_eq!(calls.borrow().len(), 1);
            assert_eq!(opened.decisions(), ["mcp:ask:allow_once"]);
        } else {
            assert!(result["acpError"].is_object(), "{result}");
            assert!(calls.borrow().is_empty());
            assert!(!opened.decisions().iter().any(|decision| decision == "mcp:orrery"));
        }
        opened.close().await;
    });
}

#[test]
fn puts_memory_search_to_a_person_when_a_rule_asks_about_it_and_allows_it_once_a_person_does() {
    puts_memory_search_to_a_person(PermissionOptionKind::AllowOnce);
}

#[test]
fn puts_memory_search_to_a_person_when_a_rule_asks_about_it_and_refuses_it_when_the_person_refuses() {
    puts_memory_search_to_a_person(PermissionOptionKind::RejectOnce);
}

#[test]
fn gives_no_other_local_tool_on_any_server_the_exception_the_policy_decides_it() {
    local(async {
        let calls = Calls::default();
        let mut other = Server::new(Kind::Memory, &calls);
        other.name = "orrery-other";
        let mut setup = Setup::new(vec![Server::new(Kind::Memory, &calls), other]);
        // Default deny: memory_search on orrery-memory is allowed; nothing else is.
        setup.permissions = json!({ "default": "deny", "rules": [] });
        let opened = setup.open().await;
        let answers = opened.turn(&[call("memory_search"), call("boom")]).await;
        assert_eq!(answers.len(), 4);
        assert_eq!(answers[0], found());
        for answer in &answers[1..] {
            refused(answer, "policy says deny");
        }
        assert_eq!(
            *calls.borrow(),
            [json!({ "tool": "memory_search", "args": { "query": "lint" } })]
        );
        let recorded = opened.recorded.borrow().clone();
        let recorded: Vec<_> = recorded
            .iter()
            .map(|(title, decision)| (&**title, &**decision))
            .collect();
        assert_eq!(
            recorded,
            [
                ("orrery-memory: memory_search", "mcp:orrery"),
                ("orrery-memory: boom", "mcp:deny"),
                ("orrery-other: memory_search", "mcp:deny"),
                ("orrery-other: boom", "mcp:deny"),
            ]
        );
        opened.close().await;
    });
}

#[test]
fn gives_the_exception_to_memory_mark_too_and_tells_the_tool_its_turn() {
    local(async {
        let calls = Calls::default();
        let mut setup = Setup::new(vec![Server::new(Kind::Marks, &calls)]);
        setup.permissions = json!({ "default": "deny", "rules": [] });
        let opened = setup.open().await;
        let answers = opened.turn(&[call("memory_mark")]).await;
        assert_eq!(answers, [json!({ "content": [{ "type": "text", "text": "marked" }] })]);
        let calls = calls.borrow().clone();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["tool"], "memory_mark");
        assert!(calls[0]["turnId"].is_string());
        assert_eq!(opened.decisions(), ["mcp:orrery"]);
        opened.close().await;
    });
}

#[test]
fn reports_a_write_that_landed_after_the_deadline_as_done_and_writes_nothing_once_the_call_ended() {
    local(async {
        let written = Calls::default();
        let opened = Setup::new(vec![Server::new(Kind::Writer, &written)]).open().await;
        let answers = opened.turn(&[call("memory_mark"), call("memory_propose")]).await;
        assert_eq!(answers[0], json!({ "content": [{ "type": "text", "text": "marked" }] }));
        assert_eq!(
            answers[1],
            failed("memory_propose did not answer: the request's deadline passed")
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(*written.borrow(), ["mark"]);
        opened.close().await;
    });
}

#[test]
fn refuses_a_call_outside_the_turn_and_records_it() {
    local(async {
        let calls = Calls::default();
        let mut setup = Setup::new(vec![Server::new(Kind::Memory, &calls)]);
        setup.env.push(("OUTSIDE_CALL", "1"));
        let opened = setup.open().await;
        refused(&opened.read("list.json").await[2], "no live turn");
        assert!(calls.borrow().is_empty());
        assert_eq!(opened.decisions(), ["mcp:orrery:no-turn"]);
        opened.close().await;
    });
}

#[test]
fn answers_a_tool_error_for_a_tool_that_fails_or_runs_out_of_time_and_the_turn_goes_on() {
    local(async {
        let opened = Setup::new(vec![Server::new(Kind::Memory, &Calls::default())])
            .open()
            .await;
        let answers = opened
            .turn(&[call("slow"), call("boom"), call("memory_search"), call("nope")])
            .await;
        assert_eq!(answers[0], failed("slow did not answer: the request's deadline passed"));
        // What the failing tool said stays in Orrery's log.
        assert_eq!(answers[1], failed("boom did not answer: the request failed"));
        assert_eq!(answers[2], found());
        refused(&answers[3], "no tool \"nope\"");
        opened.close().await;
    });
}

#[test]
fn are_left_out_for_an_agent_without_mcp_over_acp_or_one_orrery_does_not_relay_for_and_the_session_opens() {
    local(async {
        let plain = || Setup::new(vec![Server::new(Kind::Memory, &Calls::default())]);
        let (mut no_acp, mut declined, mut off) = (plain(), plain(), plain());
        no_acp.env.push(("NO_ACP", "1"));
        declined.relay = RelayMcpServers::When(Rc::new(|_| false));
        off.relay = RelayMcpServers::Always(false);
        let all = [no_acp, declined, off].map(|setup| async {
            let opened = setup.open().await;
            assert_eq!(opened.given().await, json!([]));
            opened.close().await;
        });
        futures_util::future::join_all(all).await;
    });
}
