//! What an agent answers is not checked by the ACP SDK, so the TypeScript session goes on with an answer
//! that leaves something out. These have no test of their own there; each was compared with it.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_acp::claude_mode::ClaudeModePin;
use orrery_acp::open_acp_session;
use orrery_base::Result;
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{AgentSession, OpenSessionOptions, PromptOptions};
use orrery_testkit::agents::ScriptedHost;
use orrery_testkit::local_paused;
use serde_json::{Value, json};

use crate::common::{Here, agent, json_of, options};

type Methods = Rc<RefCell<Vec<String>>>;
/// The parameters of each request about a session, as the agent got them.
type Told = Rc<RefCell<Vec<Value>>>;

/// The options of a session with an agent that answers each method in `answers` with what is there, and
/// what it was asked. A `session/prompt` is told of three times first: once for this session, `s-1`, once
/// for another, and once for one whose name is empty.
fn answering(answers: Value) -> (OpenSessionOptions, Methods) {
    let asked = Methods::default();
    let methods = asked.clone();
    let host = ScriptedHost::new(move |mut script| {
        let (answers, methods) = (answers.clone(), methods.clone());
        async move {
            while let Some(message) = script.read().await {
                let method = message["method"].as_str().unwrap_or_default().to_owned();
                methods.borrow_mut().push(method.clone());
                if method == "session/prompt" {
                    for session in ["s-1", "other", ""] {
                        let content = json!({ "type": "text", "text": "hello" });
                        let update = json!({ "sessionUpdate": "agent_message_chunk", "content": content });
                        let params = json!({ "sessionId": session, "update": update });
                        script
                            .write(json!({ "jsonrpc": "2.0", "method": "session/update", "params": params }))
                            .await;
                    }
                }
                if let Some(answer) = answers.get(&method) {
                    script.answer(&message, answer.clone()).await;
                }
            }
        }
    });
    let mut options = options(
        &Here::new(),
        agent(json!({ "id": "loose", "command": "never-spawned" })),
    );
    options.host = host;
    options.handshake_timeout_ms = Some(100);
    (options, asked)
}

fn mode(current: &str) -> Value {
    json!({ "id": "mode", "currentValue": current, "options": [{ "value": "auto" }, { "value": "default" }] })
}

async fn told(session: &Rc<dyn AgentSession>) -> (Result<StopReason>, usize) {
    let updates = Rc::new(RefCell::new(0));
    let counted = updates.clone();
    let _listening = session.on_update(Box::new(move |_| *counted.borrow_mut() += 1));
    let turn = session.prompt("go".into(), PromptOptions::default()).await;
    (turn.map(|turn| turn.stop_reason), updates.take())
}

#[test]
fn a_session_load_answered_with_nothing_has_loaded_the_session() {
    local_paused(async {
        for nothing in [json!(null), json!({}), json!(true)] {
            let (mut options, asked) = answering(json!({
                "initialize": { "agentCapabilities": { "loadSession": true } },
                "session/load": nothing,
            }));
            options.resume_session_id = Some("earlier".to_owned());
            let continuity: Rc<RefCell<Vec<Value>>> = Rc::default();
            let told = continuity.clone();
            options.on_session_continuity = Some(Rc::new(move |state| told.borrow_mut().push(json_of(&state))));
            let session = open_acp_session(options).await.unwrap();
            assert_eq!(session.acp_session_id(), "earlier");
            assert_eq!(session.config_options(), []);
            assert_eq!(
                continuity.take(),
                [json!({ "mode": "loaded", "reason": "load-supported" })]
            );
            assert_eq!(asked.take(), ["initialize", "session/load"]);
            session.close().await.unwrap();
        }
    });
}

#[test]
fn a_session_load_with_options_that_cannot_be_read_has_failed() {
    local_paused(async {
        let (mut options, asked) = answering(json!({
            "initialize": { "agentCapabilities": { "loadSession": true } },
            "session/load": { "configOptions": [{ "id": "mode" }] },
            "session/new": { "sessionId": "s-1" },
        }));
        options.resume_session_id = Some("earlier".to_owned());
        let session = open_acp_session(options).await.unwrap();
        assert_eq!(session.acp_session_id(), "s-1");
        assert_eq!(asked.take(), ["initialize", "session/load", "session/new"]);
        session.close().await.unwrap();
    });
}

/// The pin that keeps Claude in Manual goes by the adapter's name.
#[test]
fn an_adapter_that_gives_no_version_is_pinned_all_the_same() {
    local_paused(async {
        let (mut options, asked) = answering(json!({
            "initialize": { "agentInfo": { "name": "@agentclientprotocol/claude-agent-acp" } },
            "session/new": { "sessionId": "s-1", "configOptions": [mode("auto")] },
            "session/set_config_option": { "configOptions": [mode("default")] },
        }));
        let pin = ClaudeModePin::new();
        options.session_meta = Some(pin.session_meta(None));
        let session = pin.guard(open_acp_session(options).await.unwrap()).await.unwrap();
        assert_eq!(asked.take(), ["initialize", "session/new", "session/set_config_option"]);
        assert_eq!(
            json_of(&session.config_options()),
            json!([{ "type": "select", "id": "mode", "name": "", "currentValue": "default",
                "options": [{ "value": "auto", "name": "" }, { "value": "default", "name": "" }] }])
        );
        session.close().await.unwrap();
    });
}

#[test]
fn a_session_without_an_id_hears_of_no_other_and_a_turn_may_end_without_a_reason() {
    local_paused(async {
        for (id, heard) in [(json!("s-1"), 1), (json!(null), 0), (json!(7), 0), (json!(""), 3)] {
            let (options, _) = answering(json!({
                "initialize": {},
                "session/new": { "sessionId": id },
                "session/prompt": {},
            }));
            let session = open_acp_session(options).await.unwrap();
            let (ended, updates) = told(&session).await;
            assert_eq!(ended.unwrap(), StopReason::default());
            assert_eq!(updates, heard, "{id}");
            session.close().await.unwrap();
        }
    });
}

/// The agent knows its session by what it answered, whatever that is.
#[test]
fn an_agent_is_told_the_session_id_that_it_gave() {
    local_paused(async {
        let text = json!([{ "type": "text", "text": "go" }]);
        for (created, prompt) in [
            (json!({ "sessionId": 7 }), json!({ "sessionId": 7, "prompt": text })),
            (
                json!({ "sessionId": { "2": null } }),
                json!({ "sessionId": { "2": null }, "prompt": text }),
            ),
            (
                json!({ "sessionId": null }),
                json!({ "sessionId": null, "prompt": text }),
            ),
            (json!({}), json!({ "prompt": text })),
        ] {
            let told = Told::default();
            let heard = told.clone();
            let (mut options, _) = answering(json!({}));
            options.host = ScriptedHost::new(move |mut script| {
                let (created, heard) = (created.clone(), heard.clone());
                async move {
                    while let Some(message) = script.read().await {
                        match message["method"].as_str().unwrap_or_default() {
                            "initialize" => script.answer(&message, json!({})).await,
                            "session/new" => script.answer(&message, created.clone()).await,
                            "session/prompt" => {
                                heard.borrow_mut().push(message["params"].clone());
                                script.answer(&message, json!({ "stopReason": "end_turn" })).await;
                            }
                            _ => {}
                        }
                    }
                }
            });
            let session = open_acp_session(options).await.unwrap();
            assert_eq!(session.acp_session_id(), "");
            session.prompt("go".into(), PromptOptions::default()).await.unwrap();
            assert_eq!(told.take(), [prompt]);
            session.close().await.unwrap();
        }
    });
}

/// A word has no fields, and nor has a list: the session goes on as with an answer that says nothing.
#[test]
fn an_answer_that_is_no_object_says_nothing() {
    local_paused(async {
        let (options, asked) = answering(json!({ "initialize": "yes", "session/new": 7, "session/prompt": ["done"] }));
        let session = open_acp_session(options).await.unwrap();
        assert_eq!(session.acp_session_id(), "");
        let (ended, _) = told(&session).await;
        assert_eq!(ended.unwrap(), StopReason::default());
        assert_eq!(asked.take(), ["initialize", "session/new", "session/prompt"]);
        session.close().await.unwrap();
    });
}

/// What a person reads of these is the text that the TypeScript daemon records.
#[test]
fn an_answer_of_null_is_a_failure_with_the_text_that_javascript_gives_it() {
    local_paused(async {
        let failed = "ACP handshake with 'loose' failed: Cannot read properties of";
        let one = json!([{ "id": "model" }]);
        let list = json!([[{ "id": "model" }]]);
        for (answers, message) in [
            (json!({ "initialize": null }), "null (reading 'protocolVersion')"),
            (
                json!({ "initialize": {}, "session/new": null }),
                "null (reading 'sessionId')",
            ),
            (
                json!({ "initialize": {}, "session/new": { "sessionId": "s-1", "configOptions": one } }),
                "undefined (reading 'filter')",
            ),
            (
                json!({ "initialize": {}, "session/new": { "sessionId": "s-1", "configOptions": list } }),
                "undefined (reading 'filter')",
            ),
        ] {
            let error = open_acp_session(answering(answers).0).await.err().unwrap();
            assert_eq!(error.message(), format!("{failed} {message}"));
        }
        let (options, _) = answering(json!({
            "initialize": {},
            "session/new": { "sessionId": "s-1" },
            "session/prompt": null,
        }));
        let session = open_acp_session(options).await.unwrap();
        let (ended, _) = told(&session).await;
        assert_eq!(
            ended.unwrap_err().message(),
            "prompt failed: Cannot read properties of null (reading 'stopReason')"
        );
        session.close().await.unwrap();
    });
}
