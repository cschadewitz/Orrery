//! From packages/agents/test/codex-app-server-client-1156.test.ts: the client against a scripted
//! peer, and the stdio line framing.

use std::rc::Rc;

use pretty_assertions::assert_eq as same;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::sync::Notify;
use tokio::task::{LocalSet, yield_now};

use super::*;

#[derive(Default)]
struct Script {
    sent: RefCell<Vec<Value>>,
    line: RefCell<Option<LineListener>>,
    hung_up: RefCell<Option<CloseListener>>,
    closed: Cell<bool>,
    more: Notify,
}

impl CodexLineTransport for Script {
    fn send(&self, line: &str) -> Result<()> {
        self.sent.borrow_mut().push(crate::json::parse(line).unwrap());
        self.more.notify_waiters();
        Ok(())
    }
    fn on_line(&self, listener: LineListener) {
        *self.line.borrow_mut() = Some(listener);
    }
    fn on_close(&self, listener: CloseListener) {
        *self.hung_up.borrow_mut() = Some(listener);
    }
    fn close(&self) {
        self.closed.set(true);
    }
}

/// A transport whose other end the test plays.
#[derive(Clone, Default)]
struct Peer(Rc<Script>);

impl Peer {
    fn client(&self, options: CodexAppServerClientOptions) -> CodexAppServerClient {
        CodexAppServerClient::new(self.0.clone(), options)
    }

    /// Deliver a raw line from Codex.
    fn line(&self, line: &str) {
        self.0.line.borrow().as_ref().unwrap()(line);
    }

    fn say(&self, message: Value) {
        self.line(&message.to_string());
    }

    fn hang_up(&self, error: Option<&OrreryError>) {
        self.0.hung_up.borrow().as_ref().unwrap()(error);
    }

    /// Wait until Orrery has sent `n` messages in all.
    async fn until(&self, n: usize) -> Value {
        loop {
            let more = self.0.more.notified();
            if let Some(message) = self.0.sent.borrow().get(n - 1) {
                return message.clone();
            }
            more.await;
        }
    }

    fn sent(&self) -> usize {
        self.0.sent.borrow().len()
    }

    fn closed(&self) -> bool {
        self.0.closed.get()
    }

    /// Play the handshake with `answer`.
    async fn handshake(
        &self,
        client: &CodexAppServerClient,
        options: CodexHandshakeOptions<'_>,
        answer: Value,
    ) -> Result<CodexAppServerHandshake> {
        let play = async {
            self.until(1).await;
            self.say(json!({ "id": 1, "result": answer }));
        };
        tokio::join!(initialize_codex_app_server(client, &options), play).0
    }

    /// A client past its handshake.
    async fn ready(options: CodexAppServerClientOptions) -> (Peer, CodexAppServerClient) {
        let peer = Peer::default();
        let client = peer.client(options);
        peer.handshake(&client, agent(), init_answer()).await.unwrap();
        (peer, client)
    }
}

fn agent() -> CodexHandshakeOptions<'static> {
    CodexHandshakeOptions {
        agent_id: "codex",
        orrery_version: "0.9.0",
        ..CodexHandshakeOptions::default()
    }
}

fn init_answer() -> Value {
    json!({
        "userAgent": "orrery/0.180.0 (Ubuntu 24.4.0; x86_64) linux (orrery; 0.9.0)",
        "codexHome": "/home/u/.codex",
        "platformFamily": "unix",
        "platformOs": "linux",
    })
}

fn init_answer_with(field: &str, value: Value) -> Value {
    let mut answer = init_answer();
    answer[field] = value;
    answer
}

/// Runs a test as the daemon runs: one thread, with time that moves when nothing else does.
fn local(test: impl Future<Output = ()>) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap();
    LocalSet::new().block_on(&runtime, test);
}

fn default() -> CodexAppServerClientOptions {
    CodexAppServerClientOptions::default()
}

fn on_ask(handler: impl Fn(&str, &Value, &Value) -> Result<CodexAnswer> + 'static) -> CodexAppServerClientOptions {
    CodexAppServerClientOptions {
        on_server_request: Some(Rc::new(move |method, params, id| {
            let answer = handler(&method, &params, &id);
            Box::pin(async move { answer })
        })),
        ..default()
    }
}

#[test]
fn handshake_sends_client_info_and_no_experimental_api_then_initialized() {
    local(async {
        let peer = Peer::default();
        let client = peer.client(default());
        let done = peer.handshake(&client, agent(), init_answer()).await.unwrap();
        same!(
            peer.until(1).await,
            json!({
                "id": 1,
                "method": "initialize",
                "params": {
                    "clientInfo": { "name": "orrery", "title": "Orrery", "version": "0.9.0" },
                    "capabilities": { "experimentalApi": false, "requestAttestation": false },
                },
            })
        );
        same!(
            done,
            CodexAppServerHandshake {
                version: "0.180.0".into(),
                codex_home: "/home/u/.codex".into(),
                platform_family: "unix".into(),
                platform_os: "linux".into(),
            }
        );
        same!(peer.until(2).await, json!({ "method": "initialized" }));
        assert!(!peer.closed());
    });
}

#[test]
fn handshake_asks_for_the_experimental_api_only_when_told_to() {
    local(async {
        let peer = Peer::default();
        let options = CodexHandshakeOptions {
            experimental_api: true,
            opt_out_notification_methods: &["thread/started"],
            ..agent()
        };
        let client = peer.client(default());
        peer.handshake(&client, options, init_answer()).await.unwrap();
        let capabilities = peer.until(1).await["params"]["capabilities"].clone();
        same!(capabilities["experimentalApi"], json!(true));
        same!(capabilities["optOutNotificationMethods"], json!(["thread/started"]));
    });
}

#[test]
fn handshake_refuses_a_codex_that_is_not_a_pinned_version_before_initialized() {
    local(async {
        for user_agent in [
            "orrery/0.171.0 (x)",
            "orrery/0.180.1",
            "other/0.180.0",
            "orrery/latest",
            "",
        ] {
            let peer = Peer::default();
            let client = peer.client(default());
            let answer = init_answer_with("userAgent", user_agent.into());
            let error = peer.handshake(&client, agent(), answer).await.unwrap_err();
            assert!(error.is(ErrorCode::NotSupported), "{user_agent}");
            assert!(
                error
                    .message()
                    .ends_with("Orrery runs this driver only with Codex 0.180.0. Install a supported Codex."),
                "{error}"
            );
            assert_eq!(peer.sent(), 1);
            assert!(peer.closed());
        }
    });
}

#[test]
fn handshake_refuses_a_pinned_codex_whose_protocol_lacks_a_method_the_session_needs() {
    local(async {
        let peer = Peer::default();
        let client = peer.client(default());
        let options = CodexHandshakeOptions {
            required_methods: &["thread/start", "thread/revert", "thread/rollback", "environment/add"],
            ..agent()
        };
        let error = peer.handshake(&client, options, init_answer()).await.unwrap_err();
        assert!(error.is(ErrorCode::NotSupported));
        assert_eq!(
            error.message(),
            "agent codex: Codex 0.180.0's app-server protocol has no thread/rollback, environment/add, which this session needs."
        );
        same!(
            Value::from(error.details().unwrap().clone()),
            json!({ "agentId": "codex", "version": "0.180.0", "missing": ["thread/rollback", "environment/add"] })
        );
        assert_eq!(peer.sent(), 1);
        assert!(peer.closed());
    });
}

#[test]
fn handshake_takes_an_experimental_method_only_with_the_experimental_api() {
    local(async {
        let peer = Peer::default();
        let client = peer.client(default());
        let options = CodexHandshakeOptions {
            experimental_api: true,
            required_methods: &["thread/start", "environment/add", "environment/status"],
            ..agent()
        };
        let done = peer.handshake(&client, options, init_answer()).await.unwrap();
        assert_eq!(done.version, "0.180.0");
        let pinned = &CODEX_APP_SERVER_PINNED[0];
        assert!(pinned.experimental_client_requests.contains(&"environment/add"));
        assert!(!pinned.client_requests.contains(&"environment/add"));
    });
}

#[test]
fn handshake_refuses_an_answer_that_is_not_the_generated_shape() {
    local(async {
        let user_agent = init_answer()["userAgent"].clone();
        for answer in [
            Value::Null,
            json!({}),
            init_answer_with("codexHome", json!(1)),
            json!({ "userAgent": user_agent }),
        ] {
            let peer = Peer::default();
            let client = peer.client(default());
            let error = peer.handshake(&client, agent(), answer).await.unwrap_err();
            assert!(error.is(ErrorCode::AgentProtocol));
            assert!(peer.closed());
        }
    });
}

#[test]
fn reads_the_version_only_from_orrerys_own_prefix() {
    for (user_agent, version) in [
        ("orrery/0.180.0 (Ubuntu)", Some("0.180.0")),
        ("orrery/0.180.0", Some("0.180.0")),
        ("orrery/0.180.0-alpha.1 (x)", None),
        ("orreryx/0.180.0", None),
        ("orrery/0.180", None),
        ("orrery/0..1", None),
    ] {
        assert_eq!(codex_version_from_user_agent(user_agent), version, "{user_agent}");
    }
    let pinned: Vec<_> = CODEX_APP_SERVER_PINNED.iter().map(|p| p.version).collect();
    assert_eq!(pinned, ["0.180.0"]);
}

#[test]
fn a_request_gives_its_result_or_the_error_answer_with_its_code() {
    local(async {
        let peer = Peer::default();
        let client = peer.client(default());
        // Both are written, in order, before either is waited for.
        let ok = client.request("account/read", json!({}));
        let bad = client.request("thread/start", json!({ "cwd": "/" }));
        assert_eq!(peer.sent(), 2);
        peer.say(json!({ "id": 2, "error": { "code": -32600, "message": "Invalid request", "data": { "x": 1 } } }));
        peer.say(json!({ "id": 1, "result": { "account": null, "requiresOpenaiAuth": true } }));
        same!(
            ok.await.unwrap(),
            json!({ "account": null, "requiresOpenaiAuth": true })
        );
        let error = bad.await.unwrap_err();
        same!(
            CodexRpcError::of(&error),
            Some(&CodexRpcError {
                code: -32600,
                message: "Invalid request".into(),
                data: Some(json!({ "x": 1 })),
            })
        );
    });
}

#[test]
fn a_request_leaves_out_params_it_has_none_of() {
    local(async {
        let peer = Peer::default();
        let client = peer.client(default());
        client.request_and_forget("configRequirements/read", None);
        same!(
            peer.until(1).await,
            json!({ "id": 1, "method": "configRequirements/read" })
        );
    });
}

#[test]
fn an_overloaded_request_is_sent_again_with_doubling_backoff_and_jitter_within_its_bound() {
    local(async {
        let peer = Peer::default();
        let client = peer.client(CodexAppServerClientOptions {
            random: Rc::new(|| 0.5),
            base_backoff_ms: 100,
            max_backoff_ms: 300,
            overload_retries: 3,
            ..default()
        });
        let request = tokio::task::spawn_local(client.request("account/read", json!({})));
        let mut waits = Vec::new();
        for n in 1..=3 {
            let sent = peer.until(n).await;
            let at = tokio::time::Instant::now();
            peer.say(json!({ "id": sent["id"], "error": { "code": CODEX_OVERLOADED, "message": "Server overloaded; retry later." } }));
            peer.until(n + 1).await;
            waits.push(at.elapsed().as_millis());
        }
        let last = peer.until(4).await;
        same!(last, json!({ "id": 4, "method": "account/read", "params": {} }));
        peer.say(json!({ "id": 4, "result": "done" }));
        same!(request.await.unwrap().unwrap(), json!("done"));
        // ceiling 100, 200, 300 (capped), scaled by 0.5 + 0.5/2 = 0.75
        assert_eq!(waits, [75, 150, 225]);
    });
}

#[test]
fn gives_up_after_the_last_retry_with_the_overload_error() {
    local(async {
        let peer = Peer::default();
        let client = peer.client(CodexAppServerClientOptions {
            overload_retries: 1,
            ..default()
        });
        let request = tokio::task::spawn_local(client.request("account/read", json!({})));
        for n in 1..=2 {
            let sent = peer.until(n).await;
            peer.say(json!({ "id": sent["id"], "error": { "code": CODEX_OVERLOADED, "message": "busy" } }));
        }
        let error = request.await.unwrap().unwrap_err();
        assert_eq!(CodexRpcError::of(&error).unwrap().code, CODEX_OVERLOADED);
        assert_eq!(peer.sent(), 2);
    });
}

#[test]
fn does_not_retry_any_other_error() {
    local(async {
        let peer = Peer::default();
        let request = peer.client(default()).request("account/read", json!({}));
        peer.say(json!({ "id": 1, "error": { "code": -32603, "message": "internal" } }));
        assert_eq!(CodexRpcError::of(&request.await.unwrap_err()).unwrap().code, -32603);
        assert_eq!(peer.sent(), 1);
    });
}

#[test]
fn a_timed_out_request_is_not_sent_again_and_a_late_answer_is_a_protocol_error() {
    local(async {
        let peer = Peer::default();
        let client = peer.client(CodexAppServerClientOptions {
            request_timeout_ms: 1_000,
            ..default()
        });
        let error = client.request("turn/start", json!({})).await.unwrap_err();
        assert!(error.is(ErrorCode::AgentTransport));
        assert_eq!(
            error.message(),
            "codex app-server did not answer turn/start within 1000 ms; whether it acted on it is unknown"
        );
        assert_eq!(peer.sent(), 1);
        // A late answer is to a request no longer pending: a protocol error, so the connection closes.
        peer.say(json!({ "id": 1, "result": {} }));
        assert!(client.closed().unwrap().is(ErrorCode::AgentProtocol));
    });
}

#[test]
fn a_request_nobody_waits_for_still_times_out() {
    local(async {
        let peer = Peer::default();
        let client = peer.client(default());
        drop(client.request("turn/interrupt", json!({})));
        tokio::time::sleep(Duration::from_millis(30_001)).await;
        peer.say(json!({ "id": 1, "result": {} }));
        assert!(client.closed().unwrap().is(ErrorCode::AgentProtocol));
    });
}

#[test]
fn every_pending_request_fails_when_the_connection_ends_and_new_ones_are_refused() {
    local(async {
        let peer = Peer::default();
        let closes = Rc::new(Cell::new(0));
        let client = peer.client(CodexAppServerClientOptions {
            on_close: Some(Rc::new({
                let closes = closes.clone();
                move |_| closes.set(closes.get() + 1)
            })),
            ..default()
        });
        let a = client.request("account/read", json!({}));
        let b = client.request("model/list", json!({}));
        peer.hang_up(Some(&OrreryError::plain("EPIPE")));
        for error in [a.await.unwrap_err(), b.await.unwrap_err()] {
            assert!(error.is(ErrorCode::AgentTransport));
            assert_eq!(error.message(), "codex app-server connection closed: EPIPE");
            same!(error.detail("cause"), Some(&json!("EPIPE")));
        }
        let refused = client.request("account/read", json!({})).await.unwrap_err();
        assert!(refused.is(ErrorCode::AgentTransport));
        assert_eq!(closes.get(), 1);
    });
}

#[test]
fn answers_an_ask_the_pinned_protocol_lists_with_the_handlers_result() {
    local(async {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let options = on_ask({
            let seen = seen.clone();
            move |method, params, id| {
                seen.borrow_mut().push(json!([method, params, id]));
                Ok(json!({ "decision": "decline" }).into())
            }
        });
        let (peer, _client) = Peer::ready(options).await;
        peer.say(
            json!({ "id": "s-1", "method": "item/commandExecution/requestApproval", "params": { "command": "ls" } }),
        );
        same!(
            peer.until(3).await,
            json!({ "id": "s-1", "result": { "decision": "decline" } })
        );
        same!(
            *seen.borrow(),
            [json!(["item/commandExecution/requestApproval", { "command": "ls" }, "s-1"])]
        );
    });
}

#[test]
fn a_handler_has_the_ask_before_the_next_line_is_read() {
    local(async {
        let asked = Rc::new(Cell::new(false));
        let mut options = on_ask({
            let asked = asked.clone();
            move |_, _, _| {
                asked.set(true);
                Ok(Value::Null.into())
            }
        });
        let when_notified = Rc::new(Cell::new(false));
        options.on_notification = Some(Rc::new({
            let (asked, when_notified) = (asked.clone(), when_notified.clone());
            move |_, _| {
                when_notified.set(asked.get());
                Ok(())
            }
        }));
        let (peer, _client) = Peer::ready(options).await;
        peer.say(json!({ "id": 1, "method": "item/tool/call", "params": {} }));
        peer.say(json!({ "method": "serverRequest/resolved", "params": {} }));
        assert!(when_notified.get());
    });
}

#[test]
fn an_ask_is_answered_after_the_lines_that_came_with_it() {
    local(async {
        let live = Rc::new(Cell::new(true));
        let mut options = on_ask({
            let live = live.clone();
            move |_, _, _| {
                let live = live.clone();
                Ok(CodexAnswer::Guarded(CodexGuardedResult {
                    value: json!("yes"),
                    fallback: json!("no"),
                    valid: Box::new(move || live.get()),
                }))
            }
        });
        options.on_notification = Some(Rc::new(move |_, _| {
            live.set(false);
            Ok(())
        }));
        let (peer, client) = Peer::ready(options).await;
        // Asks are answered in the order they came, and after what followed them.
        for id in [1, 2] {
            peer.say(json!({ "id": id, "method": "item/tool/call", "params": {} }));
        }
        peer.say(json!({ "method": "turn/completed", "params": {} }));
        same!(peer.until(3).await, json!({ "id": 1, "result": "no" }));
        same!(peer.until(4).await, json!({ "id": 2, "result": "no" }));
        // A line that ends the connection leaves nothing to answer.
        peer.say(json!({ "id": 3, "method": "item/tool/call", "params": {} }));
        peer.line("not JSON");
        yield_now().await;
        yield_now().await;
        assert!(client.closed().is_some());
        assert_eq!(peer.sent(), 4);
    });
}

#[test]
fn a_guarded_result_is_settled_as_it_is_written_the_value_while_it_is_valid_else_the_fallback() {
    local(async {
        let valid = Rc::new(Cell::new(true));
        let retire = Rc::new(Cell::new(true));
        let mut options = on_ask({
            let valid = valid.clone();
            move |_, _, _| {
                let valid = valid.clone();
                Ok(CodexAnswer::Guarded(CodexGuardedResult {
                    value: json!({ "answers": { "q": ["A"] } }),
                    fallback: json!({ "answers": {} }),
                    valid: Box::new(move || valid.get()),
                }))
            }
        });
        // What retires the ask runs after the handler returned, just before the write.
        options.before_answer_write = Some(Rc::new({
            let (valid, retire) = (valid.clone(), retire.clone());
            move |method| {
                assert_eq!(method, "item/tool/requestUserInput");
                if retire.get() {
                    valid.set(false);
                }
            }
        }));
        let (peer, _client) = Peer::ready(options).await;
        peer.say(json!({ "id": 5, "method": "item/tool/requestUserInput", "params": {} }));
        same!(peer.until(3).await, json!({ "id": 5, "result": { "answers": {} } }));
        valid.set(true);
        retire.set(false);
        peer.say(json!({ "id": 6, "method": "item/tool/requestUserInput", "params": {} }));
        same!(
            peer.until(4).await,
            json!({ "id": 6, "result": { "answers": { "q": ["A"] } } })
        );
    });
}

#[test]
fn answers_a_handlers_rpc_error_as_an_error_and_any_other_as_an_internal_error() {
    local(async {
        let options = on_ask(|method, _, _| {
            if method == "item/tool/requestUserInput" {
                return Err(CodexRpcError {
                    data: Some(json!({ "why": 1 })),
                    ..CodexRpcError::new(-32000, "nobody to ask")
                }
                .into());
            }
            Err(OrreryError::plain("secret detail"))
        });
        let (peer, _client) = Peer::ready(options).await;
        peer.say(json!({ "id": 7, "method": "item/tool/requestUserInput", "params": {} }));
        same!(
            peer.until(3).await,
            json!({ "id": 7, "error": { "code": -32000, "message": "nobody to ask", "data": { "why": 1 } } })
        );
        peer.say(json!({ "id": 8, "method": "item/fileChange/requestApproval", "params": {} }));
        same!(
            peer.until(4).await,
            json!({ "id": 8, "error": { "code": -32603, "message": "Orrery could not answer item/fileChange/requestApproval" } })
        );
    });
}

#[test]
fn an_ask_the_pinned_protocol_does_not_list_or_with_no_handler_is_answered_as_not_handled() {
    local(async {
        let never = || on_ask(|_, _, _| panic!("the handler was asked"));
        let (peer, _client) = Peer::ready(never()).await;
        peer.say(json!({ "id": 9, "method": "made/up", "params": {} }));
        same!(
            peer.until(3).await,
            json!({ "id": 9, "error": { "code": JSONRPC_METHOD_NOT_FOUND, "message": "Orrery does not handle made/up" } })
        );
        let (bare, _client) = Peer::ready(default()).await;
        bare.say(json!({ "id": 10, "method": "item/tool/call", "params": {} }));
        same!(bare.until(3).await["error"]["code"], json!(JSONRPC_METHOD_NOT_FOUND));
        // Before the handshake, no ask is listed.
        let early = Peer::default();
        let _client = early.client(never());
        early.say(json!({ "id": 1, "method": "item/commandExecution/requestApproval", "params": {} }));
        same!(early.until(1).await["error"]["code"], json!(JSONRPC_METHOD_NOT_FOUND));
    });
}

#[test]
fn delivers_notifications_extra_fields_and_all() {
    local(async {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let peer = Peer::default();
        let _client = peer.client(CodexAppServerClientOptions {
            on_notification: Some(Rc::new({
                let seen = seen.clone();
                move |method, params| {
                    seen.borrow_mut().push((method.to_owned(), params.clone()));
                    Ok(())
                }
            })),
            ..default()
        });
        peer.say(json!({ "method": "configWarning", "params": { "summary": "s" }, "emittedAtMs": 1 }));
        peer.say(json!({ "method": "turn/completed" }));
        same!(
            *seen.borrow(),
            [
                ("configWarning".to_owned(), json!({ "summary": "s" })),
                ("turn/completed".to_owned(), Value::Null),
            ]
        );
    });
}

#[test]
fn a_notification_the_handler_cannot_read_closes_the_connection_as_a_protocol_error() {
    local(async {
        let closes = Rc::new(Cell::new(0));
        let peer = Peer::default();
        let client = peer.client(CodexAppServerClientOptions {
            on_notification: Some(Rc::new(|_, _| Err(OrreryError::plain("cannot read it")))),
            on_close: Some(Rc::new({
                let closes = closes.clone();
                move |_| closes.set(closes.get() + 1)
            })),
            ..default()
        });
        let pending = client.request("thread/start", json!({}));
        peer.say(json!({ "method": "item/started", "params": {} }));
        assert!(pending.await.unwrap_err().is(ErrorCode::AgentProtocol));
        assert_eq!(
            client.closed().unwrap().message(),
            "codex app-server sent a item/started notification Orrery could not read (cannot read it); Orrery closed the connection"
        );
        assert_eq!(closes.get(), 1);
        assert!(peer.closed());
    });
}

#[test]
fn a_malformed_message_closes_the_connection() {
    local(async {
        for (name, line) in [
            ("not JSON", "{not json"),
            ("an array", "[1]"),
            ("a number", "3"),
            ("a non-string method", r#"{"method":3}"#),
            ("a fractional request id", r#"{"id":1.5,"method":"x"}"#),
            ("a null request id", r#"{"id":null,"method":"x"}"#),
            ("neither method nor id", r#"{"result":1}"#),
            ("a string id answer", r#"{"id":"1","result":1}"#),
            ("an answer to nothing pending", r#"{"id":99,"result":1}"#),
            (
                "both result and error",
                r#"{"id":1,"result":1,"error":{"code":1,"message":"m"}}"#,
            ),
            ("neither result nor error", r#"{"id":1}"#),
            (
                "a number no double holds, which would read as null",
                r#"{"id":1,"result":{"data":[],"nextCursor":1e999}}"#,
            ),
        ] {
            let peer = Peer::default();
            let client = peer.client(default());
            let pending = client.request("account/read", json!({}));
            peer.line(line);
            assert!(pending.await.unwrap_err().is(ErrorCode::AgentProtocol), "{name}");
            let why = client.closed().unwrap();
            assert!(why.message().ends_with("Orrery closed the connection"), "{name}: {why}");
            assert!(peer.closed(), "{name}");
        }
    });
}

#[test]
fn a_malformed_error_answer_fails_only_that_request_and_is_not_codexs_refusal() {
    local(async {
        for error in [
            json!("nope"),
            json!({ "code": "-32602", "message": "bad input" }),
            json!({ "code": -32602.5, "message": "bad input" }),
            json!({ "code": 9_007_199_254_740_992_i64, "message": "bad input" }),
            json!({ "message": "bad input" }),
            json!({ "code": -32602 }),
        ] {
            let peer = Peer::default();
            let client = peer.client(default());
            let request = client.request("account/read", json!({}));
            peer.say(json!({ "id": 1, "error": error }));
            let found = request.await.unwrap_err();
            assert!(CodexRpcError::of(&found).is_none(), "{error}");
            assert!(found.is(ErrorCode::AgentProtocol), "{error}");
            assert_eq!(
                found.message(),
                "codex app-server answered account/read with a malformed error"
            );
            assert!(client.closed().is_none());
        }
    });
}

#[test]
fn a_well_formed_error_answer_is_codexs_refusal() {
    local(async {
        let peer = Peer::default();
        let request = peer.client(default()).request("turn/start", json!({}));
        peer.say(json!({ "id": 1, "error": { "code": -32602, "message": "bad input", "data": { "field": "input" } } }));
        same!(
            CodexRpcError::of(&request.await.unwrap_err()),
            Some(&CodexRpcError {
                code: -32602,
                message: "bad input".into(),
                data: Some(json!({ "field": "input" })),
            })
        );
    });
}

/// The framing over real pipes, and what it delivered.
struct Framing {
    transport: Rc<dyn CodexLineTransport>,
    lines: Rc<RefCell<Vec<String>>>,
    closes: Rc<RefCell<Vec<Option<String>>>>,
    stdin: tokio::io::DuplexStream,
    stdout: Option<tokio::io::DuplexStream>,
}

impl Framing {
    fn new(max: usize) -> Self {
        let (stdin, to_stdin) = tokio::io::duplex(1024);
        let (stdout, from_stdout) = tokio::io::duplex(1024);
        let transport = stdio_line_transport(to_stdin, from_stdout, max);
        let (lines, closes) = (Rc::new(RefCell::default()), Rc::new(RefCell::default()));
        transport.on_line(Box::new({
            let lines: Rc<RefCell<Vec<String>>> = lines.clone();
            move |line| lines.borrow_mut().push(line.to_owned())
        }));
        transport.on_close(Box::new({
            let closes: Rc<RefCell<Vec<Option<String>>>> = closes.clone();
            move |error| closes.borrow_mut().push(error.map(ToString::to_string))
        }));
        Framing {
            transport,
            lines,
            closes,
            stdin,
            stdout: Some(stdout),
        }
    }

    /// Codex writes one chunk, and Orrery reads it.
    async fn says(&mut self, chunk: impl AsRef<[u8]>) {
        self.stdout.as_mut().unwrap().write_all(chunk.as_ref()).await.unwrap();
        for _ in 0..3 {
            yield_now().await;
        }
    }

    fn lines(&self) -> Vec<String> {
        self.lines.borrow().clone()
    }

    fn closes(&self) -> Vec<Option<String>> {
        self.closes.borrow().clone()
    }
}

fn too_long() -> Vec<Option<String>> {
    vec![Some("codex app-server sent a line longer than 8 bytes".to_owned())]
}

#[test]
fn splits_lines_across_and_within_chunks_and_writes_one_line_per_message() {
    local(async {
        let mut framing = Framing::new(DEFAULT_MAX_LINE_BYTES);
        framing.says("{\"a\":").await;
        framing.says("1}\r\n\n{\"b\":\"é").await;
        framing.says([0xc3]).await;
        framing.says([&[0xa9], &b"\"}\n"[..]].concat()).await;
        assert_eq!(framing.lines(), ["{\"a\":1}", "{\"b\":\"éé\"}"]);
        framing.transport.send("{\"id\":1}").unwrap();
        framing.transport.send("{\"id\":2}").unwrap();
        framing.transport.close();
        let mut written = String::new();
        framing.stdin.read_to_string(&mut written).await.unwrap();
        assert_eq!(written, "{\"id\":1}\n{\"id\":2}\n");
    });
}

/// Rust only: Node's `child.stdin` keeps quiet about a write after the exit.
#[cfg(unix)]
#[test]
fn reads_what_codex_wrote_before_it_exited_though_a_message_no_longer_reaches_it() {
    use orrery_base::child_process::{ChildProcess, SpawnOptions};
    local(async {
        let codex = ChildProcess::spawn_shell("echo '{\"a\":1}'; echo '{\"b\":2}'", &SpawnOptions::default()).unwrap();
        codex.exited().await;
        let transport = stdio_line_transport(
            codex.take_stdin().unwrap(),
            codex.take_stdout().unwrap(),
            DEFAULT_MAX_LINE_BYTES,
        );
        let (seen, closed) = (Rc::new(RefCell::new(Vec::new())), Rc::new(Notify::new()));
        transport.on_line(Box::new({
            let seen = seen.clone();
            move |line| seen.borrow_mut().push(line.to_owned())
        }));
        transport.on_close(Box::new({
            let (seen, closed) = (seen.clone(), closed.clone());
            move |error| {
                seen.borrow_mut().push(format!("{:?}", error.map(ToString::to_string)));
                closed.notify_one();
            }
        }));
        transport.send("{\"id\":1}").unwrap();
        closed.notified().await;
        assert_eq!(*seen.borrow(), ["{\"a\":1}", "{\"b\":2}", "None"]);
    });
}

#[test]
fn closes_with_an_error_on_a_line_longer_than_the_limit() {
    local(async {
        let mut framing = Framing::new(8);
        framing.says("12345").await;
        framing.says("6789").await;
        assert_eq!(framing.closes(), too_long());
        framing.says("\n").await;
        assert!(framing.lines().is_empty());
        let refused = framing.transport.send("x").unwrap_err();
        assert!(refused.message().contains("closed"));
    });
}

#[test]
fn holds_a_completed_line_to_the_limit_however_the_bytes_are_split() {
    local(async {
        for chunks in [
            &["xxxxxxxxx\n"][..],
            &["xxxx", "xxxxx\n"],
            &["xxxxxxxx", "x\n"],
            &["xxxxxxxxx", "\n"],
        ] {
            let mut framing = Framing::new(8);
            framing.says("{\"a\":1}\n").await;
            for chunk in chunks {
                framing.says(chunk).await;
            }
            assert_eq!(framing.lines(), ["{\"a\":1}"], "{chunks:?}");
            assert_eq!(framing.closes(), too_long(), "{chunks:?}");
        }
    });
}

#[test]
fn accepts_a_line_of_exactly_the_limit_and_counts_a_cr_toward_it() {
    local(async {
        for (chunks, line) in [
            (&["12345678\n"][..], "12345678"),
            (&["1234", "5678\n"], "12345678"),
            (&["12345678", "\n"], "12345678"),
            (&["1234567\r\n"], "1234567"),
        ] {
            let mut framing = Framing::new(8);
            for chunk in chunks {
                framing.says(chunk).await;
            }
            assert_eq!(framing.lines(), [line], "{chunks:?}");
            assert!(framing.closes().is_empty());
        }
        let mut over = Framing::new(8);
        over.says("12345678\r\n").await;
        assert!(over.lines().is_empty());
        assert_eq!(over.closes(), too_long());
    });
}

#[test]
fn refuses_the_rest_of_a_chunk_once_a_line_in_it_is_over_the_limit() {
    local(async {
        let mut framing = Framing::new(8);
        framing.says("123456789\n{\"b\":2}\n").await;
        assert!(framing.lines().is_empty());
        assert_eq!(framing.closes(), too_long());
    });
}

#[test]
fn closes_once_when_the_output_ends() {
    local(async {
        let mut framing = Framing::new(8);
        framing.stdout.take();
        for _ in 0..3 {
            yield_now().await;
        }
        framing.transport.close();
        assert_eq!(framing.closes(), [None]);
    });
}
