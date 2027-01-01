//! From packages/agents/test/acp-stable-boundary.test.ts: the wire boundaries of the SDK's stable
//! profile. The agent is played over real NDJSON; the host never runs a process or touches a file. These
//! synthetic payloads document Orrery's supported profile, not any installed provider's behavior. What
//! the SDK's own handlers make of what Orrery sends is not repeated here: that is the TypeScript SDK.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_acp::open_acp_session;
use orrery_contracts::acp::{ContentBlock, StopReason};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions, PromptInput, PromptOptions, TurnResult};
use orrery_testkit::agents::{Script, ScriptedHost};
use orrery_testkit::local;
use serde_json::{Value, json};

use crate::common::{agent, json_of, typed};

const CWD: &str = "/synthetic/acp-stable";

fn meta() -> Value {
    json!({ "orrery/idempotencyKey": "synthetic-key", "custom": { "retained": true } })
}

fn text() -> Value {
    json!({ "type": "text", "text": "supported content" })
}

/// What the agent of a test was sent, by method.
type Sent = Rc<RefCell<Vec<(String, Value)>>>;

/// An agent that opens a session, and sends `updates` in the one prompt it answers with `result`.
async fn play(mut agent: Script, capabilities: Value, updates: Vec<Value>, result: Value, sent: Sent) {
    while let Some(message) = agent.read().await {
        let method = message["method"].as_str().unwrap_or_default().to_owned();
        sent.borrow_mut().push((method.clone(), message["params"].clone()));
        match &*method {
            "initialize" => {
                let answer = json!({ "protocolVersion": 1, "agentCapabilities": capabilities });
                agent.answer(&message, answer).await;
            }
            "session/new" => agent.answer(&message, json!({ "sessionId": "stable-session" })).await,
            "session/prompt" => {
                for update in &updates {
                    let params = json!({ "sessionId": "stable-session", "update": update });
                    let update = json!({ "jsonrpc": "2.0", "method": "session/update", "params": params });
                    agent.write(update).await;
                }
                agent.answer(&message, result.clone()).await;
            }
            _ => {}
        }
    }
}

async fn open(
    capabilities: Value,
    updates: Vec<Value>,
    result: Value,
    additional_directories: Option<Vec<String>>,
) -> (Rc<dyn AgentSession>, Sent) {
    let sent = Sent::default();
    let seen = sent.clone();
    let host = ScriptedHost::new(move |script| {
        play(
            script,
            capabilities.clone(),
            updates.clone(),
            result.clone(),
            seen.clone(),
        )
    });
    let agent = agent(json!({ "id": "stable-boundary", "command": "never-spawned" }));
    let mut options = OpenSessionOptions::new(host, agent, CWD);
    options.additional_directories = additional_directories;
    (open_acp_session(options).await.unwrap(), sent)
}

#[test]
fn does_not_deliver_an_unadvertised_update_but_preserves_stable_updates_and_completion() {
    let unstable = [
        json!({
            "sessionUpdate": "plan_update",
            "plan": { "type": "markdown", "planId": "p", "content": "plan" },
        }),
        json!({ "sessionUpdate": "plan_removed", "planId": "p" }),
        json!({ "sessionUpdate": "subagent_update", "sessionId": "child", "state": { "state": "idle" } }),
        json!({ "sessionUpdate": "session_message", "messageId": "m" }),
        json!({ "sessionUpdate": "session_message_chunk", "messageId": "m", "content": text() }),
    ];
    for update in unstable {
        local(async {
            let usage = json!({ "sessionUpdate": "usage_update", "used": 2, "size": 10, "_meta": meta() });
            let message = json!({ "sessionUpdate": "agent_message_chunk", "content": text() });
            let updates = vec![update, usage.clone(), message.clone()];
            let (session, _) = open(json!({}), updates, json!({ "stopReason": "end_turn" }), None).await;
            let seen: Rc<RefCell<Vec<Value>>> = Rc::default();
            let heard = seen.clone();
            let _hears = session.on_update(Box::new(move |event| heard.borrow_mut().push(json_of(&event.raw))));
            let turn = session.prompt("go".into(), PromptOptions::default()).await.unwrap();
            assert_eq!(turn.stop_reason, StopReason::EndTurn);
            assert_eq!(*seen.borrow(), [usage, message]);
            session.close().await.unwrap();
        });
    }
}

#[test]
fn advertises_neither_plan_nor_subagent_updates_to_an_agent() {
    local(async {
        let (session, sent) = open(json!({}), vec![], json!({ "stopReason": "end_turn" }), None).await;
        let sent = sent.borrow().clone();
        let seen: Vec<&Value> = sent
            .iter()
            .filter(|(method, _)| method == "initialize")
            .map(|(_, params)| params)
            .collect();
        assert_eq!(seen.len(), 1);
        let capabilities = seen[0]["clientCapabilities"].as_object().unwrap();
        assert!(!capabilities.contains_key("plan") && !capabilities.contains_key("subagents"));
        session.close().await.unwrap();
    });
}

#[test]
fn preserves_orrerys_additional_directories_and_an_embedded_resource() {
    local(async {
        let capabilities = json!({
            "promptCapabilities": { "embeddedContext": true },
            "sessionCapabilities": { "additionalDirectories": {} },
        });
        let extra = Some(vec!["/synthetic/extra".to_owned()]);
        let (session, sent) = open(capabilities, vec![], json!({ "stopReason": "end_turn" }), extra).await;
        assert!(session.prompt_capabilities().unwrap().embedded_context);
        let resource = json!({
            "type": "resource",
            "resource": {
                "uri": "file:///synthetic/context.txt",
                "mimeType": "text/plain",
                "text": "embedded context",
                "_meta": meta(),
            },
            "_meta": meta(),
        });
        let blocks: Vec<ContentBlock> = typed(json!([text(), resource]));
        let input = PromptInput::Blocks(blocks);
        session.prompt(input, PromptOptions::default()).await.unwrap();
        let sent = sent.borrow().clone();
        let of = |method: &str| &sent.iter().find(|(name, _)| name == method).unwrap().1;
        assert_eq!(
            *of("session/new"),
            json!({ "cwd": CWD, "additionalDirectories": ["/synthetic/extra"], "mcpServers": [] })
        );
        assert_eq!(
            *of("session/prompt"),
            json!({ "sessionId": "stable-session", "prompt": [text(), resource] })
        );
        session.close().await.unwrap();
    });
}

#[test]
fn exposes_only_orrerys_stable_turn_result_not_experimental_usage() {
    local(async {
        let usage = json!({ "totalTokens": 3, "inputTokens": 2, "outputTokens": 1 });
        let result = json!({ "stopReason": "end_turn", "usage": usage });
        let (session, _) = open(json!({}), vec![], result, None).await;
        let turn = session.prompt("go".into(), PromptOptions::default()).await.unwrap();
        assert_eq!(turn, TurnResult::new(StopReason::EndTurn, turn.duration_ms));
        session.close().await.unwrap();
    });
}
