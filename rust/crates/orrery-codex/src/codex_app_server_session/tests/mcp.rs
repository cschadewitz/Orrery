//! MCP servers Orrery configures (#1163).

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::{LogLevel, Promise};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::AgentSpec;
use orrery_js::json::{stringify, to_value};
use orrery_testkit::{Lines, local};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::asking::*;
use crate::codex_app_server_mcp::{CodexMcpServerStatus, CodexMcpStartup};
use crate::codex_session_fixture::*;

/// The agent with an MCP server `m`, and this permission policy when one is given.
fn with_servers(permissions: Option<Value>) -> AgentSpec {
    let server = json!({
        "name": "m",
        "command": "/usr/bin/mcp-m",
        "args": ["--serve"],
        "env": { "M_TOKEN": "lit-value" },
    });
    let mut more = json!({ "mcpServers": [server] });
    if let Some(permissions) = permissions {
        more["permissions"] = permissions;
    }
    agent(more)
}

/// Codex calls the server's tool.
fn call(over: Value) -> Value {
    merged(
        json!({
            "type": "mcpToolCall",
            "id": "call_1",
            "server": "m",
            "tool": "touch",
            "status": "inProgress",
            "arguments": { "file": "x.txt" },
            "readOnlyHint": true,
        }),
        over,
    )
}

fn call_named(id: &str) -> Value {
    call(json!({ "id": id }))
}

/// Codex asks whether the server may run the tool.
fn ask(over: Value, meta: Value) -> Value {
    let meta = merged(
        json!({
            "codex_approval_kind": "mcp_tool_call",
            "tool_name": "touch",
            "tool_annotations": { "readOnlyHint": true },
            "tool_description": "write a file",
            "tool_params": { "file": "x.txt" },
        }),
        meta,
    );
    merged(
        json!({
            "threadId": "thr_1",
            "turnId": "turn_1",
            "serverName": "m",
            "environmentId": null,
            "mode": "form",
            "message": "Allow the m MCP server to run tool \"touch\"?",
            "requestedSchema": { "type": "object", "properties": {} },
            "_meta": meta,
        }),
        over,
    )
}

/// The ask that fits [`call`].
fn plain_ask() -> Value {
    ask(json!({}), json!({}))
}

fn started_call(peer: &Proc, item: Value) {
    started_item(peer, "turn_1", item);
}

fn finished(peer: &Proc, item: Value) {
    let item = merged(item, json!({ "status": "completed" }));
    peer.notify(
        "item/completed",
        json!({ "threadId": "thr_1", "turnId": "turn_1", "item": item }),
    );
}

/// Asks in a turn, and keeps the answers.
#[derive(Clone)]
struct Asker {
    peer: Rc<Proc>,
    next: Rc<Cell<usize>>,
    answers: Seen<Value>,
}

impl Asker {
    async fn ask(&self, params: Value) {
        let id = format!("mcp_{}", self.next.replace(self.next.get() + 1));
        let answer = self.peer.ask(id, "mcpServer/elicitation/request", params).await;
        self.answers.push(answer);
    }
}

/// A Codex whose turn runs `script`, then completes; and the answers to its asks.
fn calling<W: Future<Output = ()> + 'static>(script: impl Fn(Asker) -> W + 'static) -> (Answers, Seen<Value>) {
    let answers = Seen::new();
    let (got, next) = (answers.clone(), Rc::new(Cell::new(0)));
    let codex = scripting(move |peer, _| {
        script(Asker {
            peer,
            next: next.clone(),
            answers: got.clone(),
        })
    });
    (codex, answers)
}

/// A Codex whose turn starts `item`, sends one ask and finishes the call.
fn calling_once(params: Value, item: Option<Value>) -> (Answers, Seen<Value>) {
    calling(move |codex| {
        let (params, item) = (params.clone(), item.clone());
        async move {
            if let Some(item) = &item {
                started_call(&codex.peer, item.clone());
            }
            codex.ask(params).await;
            if let Some(item) = item {
                finished(&codex.peer, item);
            }
        }
    })
}

fn accepted() -> Value {
    json!({ "action": "accept", "content": null, "_meta": null })
}

fn declined() -> Value {
    json!({ "action": "decline", "content": null, "_meta": null })
}

#[test]
fn gives_the_thread_the_agents_servers_in_thread_start_every_call_asked_never_on_the_command_line() {
    local(async {
        let s = scripted(base());
        let session = open(&s, |o| o.agent = with_servers(None)).await.unwrap();
        assert_eq!(
            s.peer().params("thread/start")["config"],
            json!({
                "mcp_servers": {
                    "m": {
                        "command": "/usr/bin/mcp-m",
                        "args": ["--serve"],
                        "env": { "M_TOKEN": "lit-value" },
                        "enabled": true,
                        "default_tools_approval_mode": "prompt",
                    },
                },
            })
        );
        let args = s.spawns()[0].agent.args.join(" ");
        for part in ["mcp-m", "lit-value", "mcp_servers"] {
            assert!(!args.contains(part), "{args}");
        }
        // the thread's servers are read back
        assert_eq!(s.peer().params("mcpServerStatus/list"), json!({ "threadId": "thr_1" }));
        session.close().await.unwrap();
    });
}

#[test]
fn starts_no_server_and_sends_no_config_for_an_agent_with_none() {
    local(async {
        let s = scripted(base());
        let session = open(&s, |_| {}).await.unwrap();
        assert!(s.peer().params("thread/start").get("config").is_none());
        session.close().await.unwrap();
    });
}

#[test]
fn puts_a_call_its_server_marks_read_only_to_orrerys_policy_as_server_tool_one_time_each() {
    local(async {
        let person = Person::new();
        // two identical calls, one after the other: each is its own item, and each is asked about
        let (codex, answers) = calling(|codex| async move {
            for id in ["call_1", "call_2"] {
                started_call(&codex.peer, call_named(id));
                codex.ask(plain_ask()).await;
                finished(&codex.peer, call_named(id));
            }
        });
        let s = scripted(codex);
        let session = open(&s, |o| {
            o.agent = with_servers(Some(json!({ "default": "ask" })));
            o.ask_permission = person.says("accept");
        })
        .await
        .unwrap();
        assert_eq!(prompt(&session, "go").await.unwrap().stop_reason, StopReason::EndTurn);
        assert_eq!(answers.all(), [accepted(), accepted()]);
        assert_eq!(person.asked.len(), 2);
        assert_has(
            &person.asked.at(0)["toolCall"],
            json!({
                "toolCallId": "call_1",
                "title": "m: touch",
                "kind": "other",
                "rawInput": { "file": "x.txt" },
            }),
        );
        session.close().await.unwrap();
    });
}

#[test]
fn declines_a_call_orrerys_policy_denies_without_asking_anybody_and_asks_a_person_even_under_an_allow() {
    local(async {
        // an MCP claim, #1021
        let person = Person::new();
        let (codex, denied) = calling_once(plain_ask(), Some(call(json!({}))));
        let d = scripted(codex);
        let deny = open(&d, |o| {
            o.agent = with_servers(Some(json!({
                "default": "allow",
                "rules": [{ "match": { "kind": "other", "titlePattern": "^m: touch$" }, "decision": "deny" }],
            })));
            o.ask_permission = person.says("accept");
        })
        .await
        .unwrap();
        prompt(&deny, "go").await.unwrap();
        assert_eq!(denied.all(), [declined()]);
        assert!(person.asked.is_empty());
        deny.close().await.unwrap();
        let (codex, allowed) = calling_once(plain_ask(), Some(call(json!({}))));
        let a = scripted(codex);
        let allow = open(&a, |o| {
            o.agent = with_servers(Some(json!({ "default": "allow" })));
            o.ask_permission = person.says("accept");
        })
        .await
        .unwrap();
        prompt(&allow, "go").await.unwrap();
        // The tool Codex names is a claim Orrery cannot verify: no allow decides it, a person does.
        assert_eq!(allowed.all(), [accepted()]);
        assert_eq!(person.asked.len(), 1);
        allow.close().await.unwrap();
    });
}

#[test]
fn declines_unasked_an_ask_for_no_call_codex_started_from_another_server_or_for_anything_but_a_tool_call() {
    local(async {
        let person = Person::new();
        let url = json!({ "mode": "url", "url": "https://example.com", "elicitationId": "e" });
        for (params, item) in [
            (plain_ask(), None),
            (
                ask(json!({}), json!({ "tool_params": { "file": "other.txt" } })),
                Some(call(json!({}))),
            ),
            (ask(json!({}), json!({ "tool_name": "rm" })), Some(call(json!({})))),
            (
                ask(json!({ "serverName": "other" }), json!({})),
                Some(call(json!({ "server": "other" }))),
            ),
            (
                ask(json!({}), json!({ "codex_approval_kind": "something_else" })),
                Some(call(json!({}))),
            ),
            (ask(url, json!({})), Some(call(json!({})))),
            (ask(json!({ "turnId": null }), json!({})), Some(call(json!({})))),
        ] {
            let (codex, answers) = calling_once(params.clone(), item);
            let s = scripted(codex);
            let session = open(&s, |o| {
                o.agent = with_servers(Some(json!({ "default": "allow" })));
                o.ask_permission = person.says("accept");
            })
            .await
            .unwrap();
            prompt(&session, "go").await.unwrap();
            assert_eq!(answers.all(), [declined()], "{params}");
            session.close().await.unwrap();
        }
        assert!(person.asked.is_empty());
    });
}

/// The answers and the person's asks of one turn that runs `script`, with calls that a person decides.
async fn asked_in<W: Future<Output = ()> + 'static>(script: impl Fn(Asker) -> W + 'static) -> (Vec<Value>, usize) {
    let person = Person::new();
    let (codex, answers) = calling(script);
    let s = scripted(codex);
    let session = open(&s, |o| {
        o.agent = with_servers(Some(json!({ "default": "ask" })));
        o.ask_permission = person.says("accept");
    })
    .await
    .unwrap();
    prompt(&session, "go").await.unwrap();
    session.close().await.unwrap();
    (answers.all(), person.asked.len())
}

#[test]
fn declines_unasked_an_ask_that_matches_identical_calls_in_flight_which_one_it_is_about_is_unknown() {
    local(async {
        let (answers, asked) = asked_in(|codex| async move {
            started_call(&codex.peer, call_named("call_1"));
            started_call(&codex.peer, call_named("call_2"));
            codex.ask(plain_ask()).await;
            finished(&codex.peer, call_named("call_1"));
            finished(&codex.peer, call_named("call_2"));
        })
        .await;
        assert_eq!((answers, asked), (vec![declined()], 0));
    });
}

#[test]
fn gives_one_call_one_decision_a_second_ask_for_the_same_call_is_declined_unasked() {
    local(async {
        let (answers, asked) = asked_in(|codex| async move {
            started_call(&codex.peer, call(json!({})));
            codex.ask(plain_ask()).await;
            codex.ask(plain_ask()).await;
            finished(&codex.peer, call(json!({})));
        })
        .await;
        assert_eq!((answers, asked), (vec![accepted(), declined()], 1));
    });
}

#[test]
fn declines_when_the_call_finished_while_a_person_was_deciding() {
    local(async {
        let person = Person::new();
        let (said, accept) = Promise::with_resolver();
        let (asked, accept) = (person.asked.clone(), Rc::new(accept));
        let (codex, answers) = calling(move |codex| {
            let (asked, accept) = (asked.clone(), accept.clone());
            async move {
                started_call(&codex.peer, call(json!({})));
                let asking = codex.clone();
                let pending = Promise::spawn(async move { asking.ask(plain_ask()).await });
                until(|| asked.len() == 1).await;
                finished(&codex.peer, call(json!({})));
                settle().await;
                accept.resolve(Ok(Some("accept".to_owned())));
                pending.await;
            }
        });
        let s = scripted(codex);
        let session = open(&s, |o| {
            o.agent = with_servers(Some(json!({ "default": "ask" })));
            let asked = person.asked.clone();
            o.ask_permission = Some(Rc::new(move |request, _, _| {
                asked.push(to_value(&request));
                Box::pin(said.clone())
            }));
        })
        .await
        .unwrap();
        prompt(&session, "go").await.unwrap();
        assert_eq!(person.asked.len(), 1);
        assert_eq!(answers.all(), [declined()]);
        session.close().await.unwrap();
    });
}

#[test]
fn keeps_a_server_named_like_an_object_property_in_the_config_it_sends() {
    local(async {
        let s = scripted(base());
        let named = json!([
            { "name": "__proto__", "command": "/usr/bin/p" },
            { "name": "constructor", "command": "/usr/bin/c" },
        ]);
        let session = open(&s, |o| o.agent = agent(json!({ "mcpServers": named })))
            .await
            .unwrap();
        let sent = s.peer().params("thread/start")["config"]["mcp_servers"].clone();
        let mut names: Vec<&String> = sent.as_object().unwrap().keys().collect();
        names.sort();
        assert_eq!(names, ["__proto__", "constructor"]);
        assert_has(&sent["__proto__"], json!({ "command": "/usr/bin/p" }));
        session.close().await.unwrap();
    });
}

fn running_servers(names: &[&str]) -> Value {
    let servers: Vec<Value> = names.iter().map(|name| json!({ "name": name })).collect();
    json!({ "data": servers, "nextCursor": null })
}

#[test]
fn refuses_the_session_when_the_thread_runs_an_mcp_server_orrery_did_not_configure() {
    local(async {
        let s = scripted(base().with("mcpServerStatus/list", running_servers(&["m", "plugin_srv"])));
        assert_fails(
            open(&s, |o| o.agent = with_servers(None)).await,
            json!({
                "code": "NOT_SUPPORTED",
                "details": { "reason": "codex-mcp-unconfigured", "servers": ["plugin_srv"] },
            }),
        );
    });
}

#[test]
fn starts_codex_with_its_apps_feature_off_and_says_where_codex_apps_comes_from_when_it_still_runs() {
    local(async {
        // #2328
        let s = scripted(base().with("mcpServerStatus/list", running_servers(&["m", "codex_apps"])));
        let refusal = failure(open(&s, |o| o.agent = with_servers(None)).await);
        assert_has(
            &error_json(&refusal),
            json!({ "details": { "reason": "codex-mcp-unconfigured", "servers": ["codex_apps"] } }),
        );
        assert_contains(refusal.message(), "apps = false under [features]");
        let args = &s.spawns()[0].agent.args;
        let at = args.iter().position(|arg| arg == "features.apps=false").unwrap();
        assert_eq!(args[at - 1], "-c");
    });
}

#[test]
fn reads_every_page_of_the_threads_servers() {
    local(async {
        let s = scripted(base().on("mcpServerStatus/list", |request, _| {
            Some(if request["params"]["cursor"] == "p2" {
                running_servers(&["late"])
            } else {
                merged(running_servers(&["m"]), json!({ "nextCursor": "p2" }))
            })
        }));
        assert_fails(
            open(&s, |o| o.agent = with_servers(None)).await,
            json!({ "details": { "reason": "codex-mcp-unconfigured", "servers": ["late"] } }),
        );
    });
}

fn startup(peer: &Proc, name: &str, status: &str, error: Option<&str>) {
    peer.notify(
        "mcpServer/startupStatus/updated",
        json!({
            "threadId": "thr_1",
            "name": name,
            "environmentId": null,
            "status": status,
            "error": error,
            "failureReason": null,
        }),
    );
}

#[test]
fn breaks_the_session_when_codex_reports_starting_a_server_orrery_did_not_configure() {
    local(async {
        let s = scripted(base());
        let session = open(&s, |o| o.agent = with_servers(None)).await.unwrap();
        startup(&s.peer(), "sneaky", "starting", None);
        settle().await;
        assert_fails(
            prompt(&session, "go").await,
            json!({ "details": { "reason": "codex-mcp-unconfigured" } }),
        );
        session.close().await.unwrap();
    });
}

#[test]
fn reports_a_server_that_failed_to_start_redacted_and_goes_on() {
    local(async {
        const WHY: &str = "MCP startup failed: No such file or directory (os error 2)";
        let (statuses, lines) = (Seen::new(), Lines::new());
        let s = scripted(base());
        let session = open(&s, |o| {
            o.agent = with_servers(None);
            o.logger = Some(lines.clone());
            let seen = statuses.clone();
            o.on_mcp_server_status = Some(Rc::new(move |status| seen.push(status)));
        })
        .await
        .unwrap();
        startup(&s.peer(), "m", "starting", None);
        startup(&s.peer(), "m", "failed", Some(WHY));
        until(|| statuses.len() == 2).await;
        assert_eq!(
            statuses.all(),
            [
                CodexMcpServerStatus {
                    server: "m".to_owned(),
                    status: CodexMcpStartup::Starting,
                    error: None,
                },
                CodexMcpServerStatus {
                    server: "m".to_owned(),
                    status: CodexMcpStartup::Failed,
                    error: Some(WHY.to_owned()),
                },
            ]
        );
        let logged = lines.all();
        let failed = logged
            .iter()
            .find(|line| line.message == "an MCP server failed to start");
        let failed = failed.expect("a line about it");
        assert_eq!(failed.level, LogLevel::Warn);
        assert_contains(&stringify(&failed.fields), r#""server":"m""#);
        session.close().await.unwrap();
    });
}

#[test]
fn refuses_an_agent_whose_server_name_codex_would_not_accept_before_anything_starts() {
    local(async {
        let s = scripted(base());
        let servers = json!([{ "name": "has space", "command": "x" }]);
        assert_fails(
            open(&s, |o| o.agent = agent(json!({ "mcpServers": servers }))).await,
            json!({ "code": "CONFIG_INVALID" }),
        );
        assert!(s.spawns().is_empty());
    });
}
