//! Malformed notifications.

use orrery_contracts::acp::StopReason;
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use crate::codex_session_fixture::*;

fn cases() -> Vec<(&'static str, Value, &'static str)> {
    vec![
        // an item without actions
        (
            "item/started",
            json!({ "item": { "type": "commandExecution", "id": "c", "command": "ls", "cwd": "/", "status": "inProgress" } }),
            "commandExecution item without",
        ),
        // a read action without a path
        (
            "item/started",
            json!({ "item": {
                "type": "commandExecution",
                "id": "c",
                "command": "cat",
                "cwd": "/",
                "status": "inProgress",
                "commandActions": [{ "type": "read" }],
            } }),
            "read command action without its path",
        ),
        // a file change without a kind
        (
            "item/started",
            json!({ "item": {
                "type": "fileChange",
                "id": "p",
                "status": "inProgress",
                "changes": [{ "path": "a", "diff": "" }],
            } }),
            "file change without",
        ),
        // an item without an id
        (
            "item/completed",
            json!({ "item": { "type": "agentMessage", "text": "x" } }),
            "item without an id and a type",
        ),
        // a message without text
        (
            "item/completed",
            json!({ "item": { "type": "agentMessage", "id": "m" } }),
            "agentMessage item without its text",
        ),
        // an MCP call without its tool
        (
            "item/started",
            json!({ "item": { "type": "mcpToolCall", "id": "m", "server": "s", "status": "inProgress" } }),
            "mcpToolCall item without",
        ),
        // a plan step with an unknown status
        (
            "turn/plan/updated",
            json!({ "plan": [{ "step": "a", "status": "doing" }] }),
            "plan step without",
        ),
        // token usage without counts
        (
            "thread/tokenUsage/updated",
            json!({ "tokenUsage": { "total": {}, "last": {} } }),
            "token usage without",
        ),
        // a delta without text
        (
            "item/agentMessage/delta",
            json!({ "itemId": "m", "delta": 3 }),
            "delta without",
        ),
        // a completed turn without a status
        (
            "turn/completed",
            json!({ "turn": { "id": "turn_1" } }),
            "turn without its id and status",
        ),
    ]
}

#[test]
fn each_fails_the_turn_as_a_protocol_error_and_stops_the_process() {
    local(async {
        for (method, params, why) in cases() {
            let params = merged(json!({ "threadId": "thr_1", "turnId": "turn_1" }), params);
            let s = scripted(turns(move |peer, _| peer.notify(method, params.clone())));
            let session = open(&s, |_| {}).await.unwrap();
            let error = failure(prompt(&session, "go").await);
            assert_eq!(error.code().as_str(), "AGENT_PROTOCOL", "{error}");
            assert_contains(error.message(), why);
            assert_contains(error.message(), &format!("a {method} notification with"));
            until(|| s.peer().was_killed()).await;
            assert_fails(prompt(&session, "again").await, json!({ "code": "AGENT_PROTOCOL" }));
            session.close().await.unwrap();
        }
    });
}

#[test]
fn ignores_params_it_does_not_read_and_notifications_it_does_not_handle() {
    local(async {
        let s = scripted(turns(|peer, turn_id| {
            peer.notify("thread/status/changed", json!({ "threadId": "thr_1", "status": 7 }));
            peer.say(json!({ "method": "some/new/notification", "params": "anything" }));
            peer.notify(
                "turn/completed",
                json!({ "threadId": "thr_1", "turn": { "id": turn_id, "status": "completed" } }),
            );
        }));
        let session = open(&s, |_| {}).await.unwrap();
        assert_eq!(prompt(&session, "go").await.unwrap().stop_reason, StopReason::EndTurn);
        assert!(!s.peer().was_killed());
        session.close().await.unwrap();
    });
}
