//! From packages/agents/test/context-recovery-357.test.ts (#357): loading an earlier session's context never
//! revives one of its permission callbacks. The peer keeps what it was told across connections; it is not a
//! provider's own persistence.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use orrery_acp::open_acp_session;
use orrery_base::{ErrorCode, Result, describe_error};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{AgentSession, OpenSessionOptions, PromptOptions};
use orrery_testkit::agents::{Script, ScriptedHost, ScriptedProcess};
use orrery_testkit::{local_paused, settle, until};
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::common::{Here, Waits, agent, asks_wait, json_of, options, turn};

const PRIVATE_CANARY: &str = "synthetic-private-context-357";

#[derive(Clone, Copy, PartialEq)]
enum Load {
    Supported,
    Unsupported,
    Failed,
    Timeout,
}

/// One connection to the peer, and what the test makes it do.
#[derive(Default)]
struct Wire {
    methods: RefCell<Vec<String>>,
    replies: RefCell<Vec<Value>>,
    end: Notify,
    die: Notify,
}

struct Fixture {
    host: Rc<ScriptedHost>,
    wires: Rc<RefCell<Vec<Rc<Wire>>>>,
}

type History = Rc<RefCell<HashMap<String, Vec<String>>>>;

async fn peer(mut script: Script, load: Load, history: History, wire: Rc<Wire>) {
    script.process.write_stderr(PRIVATE_CANARY);
    let mut session = "provider-history".to_owned();
    let mut prompt: Option<Value> = None;
    loop {
        let message = tokio::select! {
            message = script.read() => message,
            () = wire.end.notified() => {
                let asked = prompt.take().expect("a prompt");
                script.answer(&asked, json!({ "stopReason": "end_turn" })).await;
                continue;
            }
            () = wire.die.notified() => return,
        };
        let Some(message) = message else { return };
        let method = message["method"].as_str().unwrap_or_default();
        if !method.is_empty() {
            wire.methods.borrow_mut().push(method.to_owned());
        }
        match method {
            "initialize" => {
                let capabilities = json!({ "loadSession": load != Load::Unsupported });
                let version = &message["params"]["protocolVersion"];
                let result = json!({ "protocolVersion": version, "agentCapabilities": capabilities });
                script.answer(&message, result).await;
            }
            "session/new" => {
                history.borrow_mut().insert(session.clone(), Vec::new());
                script.answer(&message, json!({ "sessionId": session })).await;
            }
            "session/load" => match load {
                Load::Timeout => {}
                Load::Failed => {
                    let error = json!({ "code": -32602, "message": PRIVATE_CANARY });
                    script
                        .write(json!({ "jsonrpc": "2.0", "id": message["id"], "error": error }))
                        .await;
                }
                Load::Supported | Load::Unsupported => {
                    session = message["params"]["sessionId"].as_str().unwrap().to_owned();
                    script.answer(&message, json!({})).await;
                }
            },
            "session/prompt" => {
                let before = {
                    let mut history = history.borrow_mut();
                    let messages = history.get_mut(&session).expect("a known session");
                    let before = messages.join("\n");
                    let blocks = message["params"]["prompt"].as_array().unwrap();
                    messages.extend(
                        blocks
                            .iter()
                            .filter_map(|block| block["text"].as_str())
                            .map(str::to_owned),
                    );
                    before
                };
                let content = json!({ "type": "text", "text": before });
                let update = json!({ "sessionUpdate": "agent_message_chunk", "content": content });
                let params = json!({ "sessionId": session, "update": update });
                script
                    .write(json!({ "jsonrpc": "2.0", "method": "session/update", "params": params }))
                    .await;
                let call = json!({ "toolCallId": "reused-tool-id", "title": "Synthetic action", "kind": "execute" });
                let options = json!([{ "optionId": "allow", "name": "Allow once", "kind": "allow_once" }]);
                let params = json!({ "sessionId": session, "toolCall": call, "options": options });
                let ask = json!({
                    "jsonrpc": "2.0",
                    "id": "reused-callback-id",
                    "method": "session/request_permission",
                    "params": params,
                });
                script.write(ask).await;
                prompt = Some(message);
            }
            "session/cancel" => {
                if let Some(asked) = prompt.take() {
                    script.answer(&asked, json!({ "stopReason": "cancelled" })).await;
                }
            }
            _ if message["id"] == "reused-callback-id" && message["result"].is_object() => {
                wire.replies.borrow_mut().push(message["result"].clone());
                if let Some(asked) = prompt.take() {
                    script.answer(&asked, json!({ "stopReason": "end_turn" })).await;
                }
            }
            _ => {}
        }
    }
}

struct Opened {
    session: Rc<dyn AgentSession>,
    continuity: Vec<Value>,
    wire: Rc<Wire>,
}

impl Fixture {
    /// Its host has no files and runs no commands: a session that tried either would panic.
    fn new(load: Load) -> Self {
        let history = History::default();
        let wires: Rc<RefCell<Vec<Rc<Wire>>>> = Rc::default();
        let made = wires.clone();
        let host = ScriptedHost::new(move |script| {
            let wire = Rc::new(Wire::default());
            made.borrow_mut().push(wire.clone());
            peer(script, load, history.clone(), wire)
        });
        Fixture { host, wires }
    }

    fn options(&self) -> OpenSessionOptions {
        let spec = json!({ "id": "context-357", "command": "never-spawned", "permissions": { "default": "ask" } });
        let mut options = options(&Here::new(), agent(spec));
        options.host = self.host.clone();
        options.cwd = "/synthetic/context-357".to_owned();
        options.handshake_timeout_ms = Some(100);
        options
    }

    async fn open(&self, mut options: OpenSessionOptions) -> Result<Opened> {
        let continuity: Rc<RefCell<Vec<Value>>> = Rc::default();
        let told = continuity.clone();
        options.on_session_continuity = Some(Rc::new(move |state| told.borrow_mut().push(json_of(&state))));
        let session = open_acp_session(options).await?;
        Ok(Opened {
            session,
            continuity: continuity.take(),
            wire: self.wires.borrow().last().expect("a peer").clone(),
        })
    }

    fn process(&self) -> Rc<ScriptedProcess> {
        self.host.processes().remove(0)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Ending {
    EndTurn,
    Cancel,
    Timeout,
    Disconnect,
}

fn loading_context_uses_a_new_invocation_and_leaves_the_old_callback_retired(ending: Ending) {
    local_paused(async move {
        let fixture = Fixture::new(Load::Supported);
        let mut asking = fixture.options();
        let waits: Waits = asks_wait(&mut asking);
        let original = fixture.open(asking.clone()).await.unwrap();
        let limit = PromptOptions {
            timeout_ms: (ending == Ending::Timeout).then_some(100),
            ..PromptOptions::default()
        };
        let first = turn(&original.session, "first", limit);
        until(|| waits.borrow().len() == 1).await;
        match ending {
            Ending::EndTurn => original.wire.end.notify_one(),
            Ending::Cancel => original.session.cancel().await.unwrap(),
            Ending::Disconnect => original.wire.die.notify_one(),
            Ending::Timeout => {}
        }
        match first.await.unwrap() {
            Ok(_) => assert!(ending != Ending::Disconnect),
            Err(error) => assert!(
                ending == Ending::Disconnect && error.is(ErrorCode::AgentProtocol),
                "{error:?}"
            ),
        }
        assert!(waits.borrow()[0].invocation.signal.aborted());
        original.session.close().await.unwrap();

        asking.resume_session_id = Some(original.session.acp_session_id().to_owned());
        asking.require_context_recovery = true;
        let recovered = fixture.open(asking).await.unwrap();
        assert_eq!(
            recovered.continuity,
            [json!({ "mode": "loaded", "reason": "load-supported" })]
        );
        assert_eq!(*recovered.wire.methods.borrow(), ["initialize", "session/load"]);
        assert_eq!(recovered.session.acp_session_id(), original.session.acp_session_id());
        assert_ne!(recovered.session.id(), original.session.id());
        let output: Rc<RefCell<Vec<String>>> = Rc::default();
        let said = output.clone();
        let _hears = recovered.session.on_update(Box::new(move |event| {
            let text = event.summary.text.clone().filter(|text| !text.is_empty());
            said.borrow_mut().extend(text);
        }));
        let second = turn(&recovered.session, "continue explicitly", PromptOptions::default());
        until(|| waits.borrow().len() == 2).await;
        assert_eq!(*output.borrow(), ["first"]);
        let mut both = waits.take().into_iter();
        let (old, new) = (both.next().unwrap(), both.next().unwrap());
        assert_ne!(new.invocation.session_id, old.invocation.session_id);
        assert_ne!(new.invocation.turn_id, old.invocation.turn_id);
        assert_ne!(new.invocation.invocation_id, old.invocation.invocation_id);
        old.answer.resolve(Ok(Some("allow".to_owned())));
        settle().await;
        assert!(!second.is_finished());
        assert!(recovered.wire.replies.borrow().is_empty());
        assert!(!new.invocation.signal.aborted());
        new.answer.resolve(Ok(Some("allow".to_owned())));
        assert_eq!(second.await.unwrap().unwrap().stop_reason, StopReason::EndTurn);
        let allowed = json!({ "outcome": { "outcome": "selected", "optionId": "allow" } });
        assert_eq!(*recovered.wire.replies.borrow(), [allowed]);
        recovered.session.close().await.unwrap();
    });
}

#[test]
fn loading_context_after_end_turn_uses_a_new_invocation_and_leaves_the_old_callback_retired() {
    loading_context_uses_a_new_invocation_and_leaves_the_old_callback_retired(Ending::EndTurn);
}

#[test]
fn loading_context_after_a_cancel_uses_a_new_invocation_and_leaves_the_old_callback_retired() {
    loading_context_uses_a_new_invocation_and_leaves_the_old_callback_retired(Ending::Cancel);
}

#[test]
fn loading_context_after_a_timeout_uses_a_new_invocation_and_leaves_the_old_callback_retired() {
    loading_context_uses_a_new_invocation_and_leaves_the_old_callback_retired(Ending::Timeout);
}

#[test]
fn loading_context_after_a_disconnect_uses_a_new_invocation_and_leaves_the_old_callback_retired() {
    loading_context_uses_a_new_invocation_and_leaves_the_old_callback_retired(Ending::Disconnect);
}

#[test]
fn refuses_required_recovery_without_a_native_id_before_spawning() {
    local_paused(async {
        for id in [None, Some(""), Some("   ")] {
            let fixture = Fixture::new(Load::Supported);
            let mut options = fixture.options();
            options.resume_session_id = id.map(str::to_owned);
            options.require_context_recovery = true;
            let error = fixture.open(options).await.err().expect("a refusal");
            assert!(error.is(ErrorCode::ConfigInvalid), "{error:?}");
            assert_eq!(
                error.detail("contextRecoveryReason"),
                Some(&json!("missing-session-id"))
            );
            assert!(fixture.host.processes().is_empty());
        }
    });
}

fn required_recovery_stops(load: Load, code: ErrorCode, reason: &'static str) {
    local_paused(async move {
        let fixture = Fixture::new(load);
        let mut options = fixture.options();
        let asked = Rc::new(Cell::new(false));
        let was_asked = asked.clone();
        options.ask_permission = Some(Rc::new(move |_, _, _| {
            was_asked.set(true);
            Box::pin(async { Ok(Some("allow".to_owned())) })
        }));
        options.resume_session_id = Some(PRIVATE_CANARY.to_owned());
        options.require_context_recovery = true;
        let error = fixture.open(options).await.err().expect("a refusal");
        assert!(error.is(code), "{error:?}");
        assert_eq!(error.detail("contextRecoveryReason"), Some(&json!(reason)));
        assert!(error.cause().is_none());
        assert!(!json_of(&describe_error(&error)).to_string().contains(PRIVATE_CANARY));
        let methods = fixture.wires.borrow()[0].methods.take();
        let load_too = ["initialize", "session/load"];
        let expected = if load == Load::Unsupported {
            &load_too[..1]
        } else {
            &load_too
        };
        assert_eq!(methods, expected);
        assert!(fixture.process().has_exited());
        assert_eq!(fixture.process().signals(), ["SIGTERM"]);
        assert!(!asked.get());
    });
}

#[test]
fn required_recovery_stops_when_load_is_unsupported() {
    required_recovery_stops(Load::Unsupported, ErrorCode::NotSupported, "load-unsupported");
}

#[test]
fn required_recovery_stops_when_load_fails_and_reports_no_private_context() {
    required_recovery_stops(Load::Failed, ErrorCode::AgentProtocol, "load-failed");
}

#[test]
fn required_recovery_stops_when_load_times_out() {
    required_recovery_stops(Load::Timeout, ErrorCode::AgentTransport, "load-timeout");
}

/// The existing fresh fallback; it cannot satisfy a durable Continue.
#[test]
fn falls_back_to_a_fresh_session_when_recovery_is_not_required() {
    for (load, reason) in [
        (Load::Unsupported, "load-unsupported"),
        (Load::Failed, "load-failed"),
        (Load::Timeout, "load-failed"),
    ] {
        local_paused(async move {
            let fixture = Fixture::new(load);
            let mut options = fixture.options();
            options.resume_session_id = Some("missing-history".to_owned());
            let opened = fixture.open(options).await.unwrap();
            assert_eq!(opened.continuity, [json!({ "mode": "fresh", "reason": reason })]);
            let all = ["initialize", "session/load", "session/new"];
            let expected: Vec<_> = all
                .into_iter()
                .filter(|method| load != Load::Unsupported || *method != "session/load")
                .collect();
            assert_eq!(*opened.wire.methods.borrow(), expected);
            opened.session.close().await.unwrap();
        });
    }
}
