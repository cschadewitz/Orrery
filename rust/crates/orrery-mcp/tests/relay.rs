//! The relay on its own, with servers played in this process. What a session puts around it (the
//! policy, turns, secrets) is tested through a session, with real processes, in orrery-acp.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{AbortController, AbortSignal, OrreryError, Promise, Result};
use orrery_contracts::acp::{Implementation, McpServer};
use orrery_contracts::agents::{
    LocalMcpCallContext, LocalMcpServer, LocalMcpServerInfo, LocalMcpTool, LocalMcpToolResult,
};
use orrery_mcp::{
    McpMessageParams, McpRelay, McpRelayDispatch, McpRelayElicitationResult, McpRelayOperation, McpRelayOptions,
    RelayedMcpServer,
};
use orrery_testkit::agents::{Script, ScriptedHost};
use orrery_testkit::{Lines, local_paused, settle};
use serde_json::{Value, json};

/// Allows a request until told otherwise, and counts what it was asked.
#[derive(Default)]
struct Gate {
    rechecks: Cell<usize>,
    refuse: RefCell<Option<&'static str>>,
    turn: AbortController,
}

struct Dispatch {
    gate: Rc<Gate>,
    signal: AbortSignal,
}

#[async_trait(?Send)]
impl McpRelayDispatch for Dispatch {
    fn dispatch(&self) -> Result<()> {
        Ok(())
    }
    async fn recheck(&self) -> Result<()> {
        self.gate.rechecks.set(self.gate.rechecks.get() + 1);
        match *self.gate.refuse.borrow() {
            Some(why) => Err(OrreryError::plain(why)),
            None => Ok(()),
        }
    }
    fn signal(&self) -> &AbortSignal {
        &self.signal
    }
    fn turn_id(&self) -> Option<&str> {
        Some("turn-1")
    }
}

fn options(host: Rc<ScriptedHost>, gate: &Rc<Gate>) -> McpRelayOptions {
    let gate = gate.clone();
    McpRelayOptions {
        host,
        cwd: "/work".to_owned(),
        env: None,
        withheld_env: Vec::new(),
        redact: Rc::new(|text| text.replace("s3cret", "[REDACTED]")),
        servers: vec![RelayedMcpServer {
            name: "tools".to_owned(),
            command: "server".to_owned(),
            args: Vec::new(),
            env: [("API_TOKEN".to_owned(), "s3cret".to_owned())].into_iter().collect(),
        }],
        local: Vec::new(),
        admitted: Promise::resolved(true),
        logger: Lines::new(),
        client_info: Implementation::new("orrery", "0.1.0"),
        authorize: Rc::new(move |_, _, _| {
            let signal = gate.turn.signal();
            let dispatch: Rc<dyn McpRelayDispatch> = Rc::new(Dispatch {
                gate: gate.clone(),
                signal,
            });
            Box::pin(async move { Ok(dispatch) })
        }),
        elicit: None,
        start_timeout_ms: None,
        request_timeout_ms: Some(1_000),
        exit_grace_ms: None,
    }
}

async fn open(script: &mut Script) {
    let initialize = script.read().await.unwrap();
    assert_eq!(initialize["method"], "initialize");
    assert_eq!(initialize["id"], 1);
    assert_eq!(initialize["params"]["protocolVersion"], "2025-06-18");
    let answer = json!({ "protocolVersion": "2025-06-18", "capabilities": { "tools": {} }, "serverInfo": { "name": "real", "version": "3" } });
    script.answer(&initialize, answer).await;
}

/// Answers every tool call with its name, unless the name says to do something else.
async fn server(mut script: Script) {
    open(&mut script).await;
    while let Some(message) = script.read().await {
        let id = &message["id"];
        match message["params"]["name"].as_str() {
            _ if id.is_null() => {}
            Some("silent") => {}
            Some("both") => {
                let both =
                    json!({ "jsonrpc": "2.0", "id": id, "result": {}, "error": { "code": 1, "message": "and" } });
                script.write(both).await;
            }
            Some("wrong-id") => {
                script
                    .write(json!({ "jsonrpc": "2.0", "id": "r9", "result": {} }))
                    .await
            }
            Some("leak") => {
                let said = format!("token s3cret\u{1b}  rejected\n{}", "x".repeat(5_000));
                script.write(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32050, "message": said, "data": "s3cret" } })).await;
            }
            Some(name) => script.answer(&message, json!({ "called": name })).await,
            None => {
                script
                    .answer(
                        &message,
                        json!({ "method": message["method"], "params": message["params"] }),
                    )
                    .await
            }
        }
    }
}

fn operation(method: &str, params: Value) -> McpRelayOperation {
    McpRelayOperation {
        method: method.to_owned(),
        params: params.as_object().cloned(),
        signal: AbortSignal::never(),
    }
}

async fn call(relay: &McpRelay, tool: &str) -> std::result::Result<Value, (i64, String, Option<Value>)> {
    serve(relay, operation("tools/call", json!({ "name": tool, "arguments": {} }))).await
}

async fn serve(
    relay: &McpRelay,
    operation: McpRelayOperation,
) -> std::result::Result<Value, (i64, String, Option<Value>)> {
    match relay.serve("tools", operation, None).await {
        Ok(result) => Ok(Value::Object(result)),
        Err(error) => Err((error.code, error.message, error.data)),
    }
}

fn failed(message: &str, reason: &str) -> std::result::Result<Value, (i64, String, Option<Value>)> {
    Err((-32603, message.to_owned(), Some(json!({ "reason": reason }))))
}

#[test]
fn starts_a_server_for_the_first_request_and_strips_the_new_request_metadata() {
    local_paused(async {
        let host = ScriptedHost::new(server);
        let gate = Rc::default();
        let relay = McpRelay::new(options(host.clone(), &gate));
        assert!(host.processes().is_empty());
        assert_eq!(
            serve(&relay, operation("server/discover", json!({}))).await.unwrap(),
            json!({ "supportedVersions": ["2026-07-28"], "capabilities": { "tools": {} }, "serverInfo": { "name": "real", "version": "3" } })
        );
        let params = json!({ "cursor": "a", "_meta": { "io.modelcontextprotocol/protocolVersion": "2026-07-28", "progressToken": 1 } });
        assert_eq!(
            serve(&relay, operation("tools/list", params)).await.unwrap(),
            json!({ "method": "tools/list", "params": { "cursor": "a", "_meta": { "progressToken": 1 } } })
        );
        assert_eq!(call(&relay, "touch").await.unwrap(), json!({ "called": "touch" }));
        assert_eq!((host.processes().len(), gate.rechecks.get()), (1, 3));
        relay.close().await;
        assert_eq!(host.processes()[0].signals(), ["SIGTERM"]);
        assert_eq!(
            call(&relay, "touch").await,
            failed("the session closed", "session-closed")
        );
    });
}

#[test]
fn refuses_what_it_does_not_relay_and_what_is_not_allowed() {
    local_paused(async {
        let host = ScriptedHost::new(server);
        let gate: Rc<Gate> = Rc::default();
        let relay = McpRelay::new(options(host.clone(), &gate));
        let refused = serve(&relay, operation("resources/read", json!({}))).await;
        assert_eq!(
            refused,
            Err((-32601, "resources/read is not relayed by Orrery".to_owned(), None))
        );
        assert!(
            serve(&relay, operation("tools/call", json!({ "name": "" })))
                .await
                .is_err()
        );
        assert!(host.processes().is_empty());
        call(&relay, "touch").await.unwrap();
        *gate.refuse.borrow_mut() = Some("the policy denies it now (s3cret)");
        assert_eq!(
            call(&relay, "touch").await,
            Err((
                -32001,
                "not allowed: the policy denies it now ([REDACTED])".to_owned(),
                None
            ))
        );
        let nobody = relay
            .serve("other", operation("ping", json!({})), None)
            .await
            .unwrap_err();
        assert_eq!(nobody.message, "no MCP server \"other\" in this session");
    });
}

#[test]
fn a_session_that_is_not_admitted_starts_nothing() {
    local_paused(async {
        let host = ScriptedHost::new(server);
        let gate = Rc::default();
        let (admitted, admit) = Promise::with_resolver();
        let relay = McpRelay::new(McpRelayOptions {
            admitted,
            ..options(host.clone(), &gate)
        });
        assert_eq!(
            call(&relay, "touch").await,
            failed("the request's deadline passed", "deadline")
        );
        admit.resolve(false);
        assert_eq!(
            call(&relay, "touch").await,
            Err((-32002, "the session was not admitted".to_owned(), None))
        );
        assert!(host.processes().is_empty());
    });
}

#[test]
fn a_session_that_closes_before_it_is_admitted_ends_a_waiting_request_as_closed() {
    local_paused(async {
        let host = ScriptedHost::new(server);
        let logger = Lines::new();
        let (admitted, admit) = Promise::with_resolver();
        let relay = McpRelay::new(McpRelayOptions {
            admitted,
            logger: logger.clone(),
            ..options(host.clone(), &Rc::default())
        });
        let asked = {
            let relay = relay.clone();
            Promise::spawn(async move { call(&relay, "touch").await })
        };
        tokio::task::yield_now().await;
        // As a session's teardown does it: nothing in between can let the request see the first alone.
        admit.resolve(false);
        let closed = Promise::spawn(relay.close());
        assert_eq!(asked.await, failed("the session closed", "session-closed"));
        closed.await;
        assert!(logger.all().is_empty());
        assert!(host.processes().is_empty());
    });
}

#[test]
fn passes_on_a_servers_error_bounded_and_redacted() {
    local_paused(async {
        let relay = McpRelay::new(options(ScriptedHost::new(server), &Rc::default()));
        let (code, message, data) = call(&relay, "leak").await.unwrap_err();
        assert_eq!((code, data), (-32050, None));
        assert!(message.starts_with("token [REDACTED]? rejected xxx"), "{message}");
        assert_eq!(message.chars().count(), 501);
        assert!(message.ends_with('…'));
    });
}

#[test]
fn ends_a_request_at_its_deadline_and_tells_the_server() {
    local_paused(async {
        let cancelled = Rc::new(RefCell::new(None));
        let host = {
            let cancelled = cancelled.clone();
            ScriptedHost::new(move |mut script| {
                let cancelled = cancelled.clone();
                async move {
                    open(&mut script).await;
                    let call = script.read_method("tools/call").await;
                    let notice = script.read_method("notifications/cancelled").await;
                    *cancelled.borrow_mut() = Some(notice["params"].clone());
                    // A late answer is expected, and dropped.
                    script.answer(&call, json!({})).await;
                    let next = script.read_method("tools/call").await;
                    script.answer(&next, json!({ "still": "here" })).await;
                    script.read().await;
                }
            })
        };
        let relay = McpRelay::new(options(host.clone(), &Rc::default()));
        assert_eq!(
            call(&relay, "slow").await,
            failed("the request's deadline passed", "deadline")
        );
        assert_eq!(call(&relay, "next").await.unwrap(), json!({ "still": "here" }));
        assert_eq!(
            *cancelled.borrow(),
            Some(json!({ "requestId": 2, "reason": "cancelled" }))
        );
        assert_eq!(host.processes().len(), 1);
    });
}

#[test]
fn a_turn_that_ends_ends_its_calls() {
    local_paused(async {
        let gate: Rc<Gate> = Rc::default();
        let relay = McpRelay::new(options(ScriptedHost::new(server), &gate));
        let calling = {
            let relay = relay.clone();
            Promise::spawn(async move { call(&relay, "silent").await })
        };
        settle().await;
        assert!(!calling.is_settled());
        gate.turn.abort_default();
        assert_eq!(calling.await, failed("the request was cancelled", "cancelled"));
    });
}

#[test]
fn settles_an_answer_json_rpc_does_not_allow_as_a_failure() {
    local_paused(async {
        let host = ScriptedHost::new(server);
        let relay = McpRelay::new(options(host.clone(), &Rc::default()));
        assert_eq!(
            call(&relay, "both").await,
            failed("the server's answer was not valid", "invalid-response")
        );
        assert_eq!(host.processes().len(), 1);
        // One that matches no request fails everything pending and stops the server.
        assert_eq!(
            call(&relay, "wrong-id").await,
            failed("the server's answer was not valid", "invalid-response")
        );
        settle().await;
        assert_eq!(host.processes()[0].signals(), ["SIGTERM"]);
        assert_eq!(call(&relay, "touch").await.unwrap(), json!({ "called": "touch" }));
        assert_eq!(host.processes().len(), 2);
    });
}

#[test]
fn a_server_that_does_not_start_is_stopped_and_started_again() {
    local_paused(async {
        let silent = Rc::new(Cell::new(true));
        let host = {
            let silent = silent.clone();
            ScriptedHost::new(move |mut script| {
                let silent = silent.get();
                async move {
                    if silent {
                        while script.read().await.is_some() {}
                    } else {
                        server(script).await;
                    }
                }
            })
        };
        let relay = McpRelay::new(McpRelayOptions {
            start_timeout_ms: Some(300),
            ..options(host.clone(), &Rc::default())
        });
        assert_eq!(
            call(&relay, "touch").await,
            failed("the MCP server \"tools\" did not start", "start-timeout")
        );
        assert_eq!(host.processes()[0].signals(), ["SIGTERM"]);
        silent.set(false);
        call(&relay, "touch").await.unwrap();
        relay.close().await;
    });
}

#[test]
fn closing_stops_a_server_that_is_still_starting() {
    local_paused(async {
        let host = ScriptedHost::new(|mut script| async move { while script.read().await.is_some() {} });
        let relay = McpRelay::new(options(host.clone(), &Rc::default()));
        let calling = {
            let relay = relay.clone();
            Promise::spawn(async move { call(&relay, "touch").await })
        };
        settle().await;
        relay.close().await;
        assert!(host.processes()[0].has_exited());
        assert_eq!(calling.await, failed("the session closed", "session-closed"));
    });
}

/// A server that asks for a form during a tool call, and answers the call with what it was told.
async fn asks(mut script: Script, mode: Value) {
    open(&mut script).await;
    let call = script.read_method("tools/call").await;
    let mut params = json!({ "message": "Which?", "requestedSchema": { "type": "object" } });
    if !mode.is_null() {
        params["mode"] = mode;
    }
    script
        .write(json!({ "jsonrpc": "2.0", "id": "form-1", "method": "elicitation/create", "params": params }))
        .await;
    let answer = script.read().await.unwrap();
    assert_eq!(answer["id"], "form-1");
    script.answer(&call, answer["result"].clone()).await;
    script.read().await;
}

#[test]
fn puts_a_servers_form_to_a_person_during_its_one_call() {
    local_paused(async {
        for (mode, expected) in [
            (Value::Null, json!({ "action": "accept", "content": { "which": "a" } })),
            (
                json!("form"),
                json!({ "action": "accept", "content": { "which": "a" } }),
            ),
            (json!("url"), json!({ "action": "decline" })),
        ] {
            let host = ScriptedHost::new(move |script| asks(script, mode.clone()));
            let relay = McpRelay::new(McpRelayOptions {
                elicit: Some(Rc::new(|form, _, _| {
                    assert_eq!((form.server.as_str(), form.message.as_str()), ("tools", "Which?"));
                    assert_eq!(form.requested_schema, Some(json!({ "type": "object" })));
                    let content = json!({ "which": "a" }).as_object().unwrap().clone();
                    Box::pin(async move { Ok(McpRelayElicitationResult::Accept { content }) })
                })),
                ..options(host, &Rc::default())
            });
            assert_eq!(call(&relay, "ask").await.unwrap(), expected);
        }
        // Without anybody to ask, the method is not offered.
        let relay = McpRelay::new(options(
            ScriptedHost::new(|mut script| async move {
                open(&mut script).await;
                let call = script.read_method("tools/call").await;
                script
                    .write(json!({ "jsonrpc": "2.0", "id": 5, "method": "elicitation/create" }))
                    .await;
                let refused = script.read().await.unwrap();
                script.answer(&call, refused["error"].clone()).await;
                script.read().await;
            }),
            &Rc::default(),
        ));
        assert_eq!(
            call(&relay, "ask").await.unwrap(),
            json!({ "code": -32601, "message": "not offered" })
        );
    });
}

/// `memory_mark` commits at once and lands late; `memory_propose` waits past its deadline first.
struct Writer {
    info: LocalMcpServerInfo,
    tools: Vec<LocalMcpTool>,
    written: Rc<RefCell<Vec<String>>>,
}

#[async_trait(?Send)]
impl LocalMcpServer for Writer {
    fn name(&self) -> &str {
        "orrery-memory"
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
        Some(150)
    }
    async fn call(
        &self,
        tool: &str,
        _args: Value,
        _signal: AbortSignal,
        context: LocalMcpCallContext,
    ) -> Result<LocalMcpToolResult> {
        assert_eq!(context.turn_id.as_deref(), Some("turn-1"));
        let committing = context.committing.unwrap();
        let wait = tokio::time::sleep(Duration::from_millis(400));
        match tool {
            "memory_mark" => {
                committing()?;
                wait.await;
            }
            "memory_propose" => {
                wait.await;
                committing()?;
            }
            _ => return Err(OrreryError::plain("the store is on fire")),
        }
        self.written.borrow_mut().push(tool.to_owned());
        Ok(LocalMcpToolResult::text("done"))
    }
}

#[test]
fn answers_for_orrerys_own_servers_over_acp() {
    local_paused(async {
        let written = Rc::new(RefCell::new(Vec::new()));
        let tool = |name: &str| LocalMcpTool {
            name: name.to_owned(),
            description: "A tool.".to_owned(),
            input_schema: json!({ "type": "object" }).as_object().unwrap().clone(),
        };
        let own: Rc<dyn LocalMcpServer> = Rc::new(Writer {
            info: LocalMcpServerInfo {
                name: "orrery-memory".to_owned(),
                version: "1".to_owned(),
            },
            tools: vec![tool("memory_mark"), tool("memory_propose"), tool("boom")],
            written: written.clone(),
        });
        assert_eq!(
            orrery_mcp::offered_orrery_memory_tools(std::slice::from_ref(&own)),
            ["memory_mark", "memory_propose"]
        );
        let host = ScriptedHost::new(server);
        let relay = McpRelay::new(McpRelayOptions {
            local: vec![own],
            ..options(host.clone(), &Rc::default())
        });
        let declared = relay.declare();
        let names: Vec<&str> = declared.iter().map(McpServer::name).collect();
        assert_eq!(names, ["tools", "orrery-memory"]);
        let McpServer::Acp(own) = &declared[1] else {
            panic!("not an ACP server")
        };
        let server_id = own.server_id.clone();
        let send = async |request_id: &str, method: &str, params: Value| {
            let mut params = params;
            params["_meta"] = json!({
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {},
            });
            let message = json!({ "serverId": server_id, "requestId": request_id, "method": method, "params": params });
            relay
                .handle_request(McpMessageParams::read(&message).unwrap(), AbortSignal::never())
                .await
                .unwrap()
        };
        let discovered = send("1", "server/discover", json!({})).await;
        assert_eq!(
            discovered["result"]["serverInfo"],
            json!({ "name": "orrery-memory", "version": "1" })
        );
        assert_eq!(discovered["result"]["instructions"], "Orrery's project memory.");
        let listed = send("2", "tools/list", json!({})).await;
        assert_eq!(
            listed["result"]["tools"][0],
            json!({ "name": "memory_mark", "description": "A tool.", "inputSchema": { "type": "object" } })
        );
        // A write that landed after the deadline is reported as done, and nothing is written once
        // the call ended.
        assert_eq!(
            send("3", "tools/call", json!({ "name": "memory_mark" })).await,
            json!({ "result": { "content": [{ "type": "text", "text": "done" }] } })
        );
        for (tool, why) in [
            ("memory_propose", "the request's deadline passed"),
            ("boom", "the request failed"),
        ] {
            let text = format!("{tool} did not answer: {why}");
            assert_eq!(
                send("4", "tools/call", json!({ "name": tool })).await,
                json!({ "result": { "content": [{ "type": "text", "text": text }], "isError": true } })
            );
        }
        assert_eq!(
            send("5", "tools/call", json!({ "name": "nope" })).await["error"]["message"],
            "no tool \"nope\" on orrery-memory"
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(*written.borrow(), ["memory_mark"]);
        assert!(host.processes().is_empty());
        relay.close().await;
        let message = json!({ "serverId": server_id, "requestId": "6", "method": "ping" });
        let gone = relay
            .handle_request(McpMessageParams::read(&message).unwrap(), AbortSignal::never())
            .await
            .unwrap_err();
        assert_eq!(gone.code, -33001);
    });
}
