//! Orrery's own tools on a session: the peer tools on a started and a resumed thread (#376), and
//! the read that is not admitted without its record (#1173, from
//! packages/agents/test/codex-app-server-orrery-tools-1173.test.ts).

use orrery_js::json::stringify;
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::asking::*;
use crate::codex_app_server_session::options::CodexOfferedOrreryTools;
use crate::codex_session_fixture::*;

/// A Codex whose turn calls `orrery/peer_send`, and Orrery's answers.
fn calling() -> (Answers, Seen<Value>) {
    let call = json!({
        "threadId": "thr_1",
        "turnId": "turn_1",
        "callId": "call_1",
        "namespace": "orrery",
        "tool": "peer_send",
        "arguments": {},
    });
    let (codex, answers) = asking(move |_| vec![Ask::new("item/tool/call", call.clone())]);
    let codex = codex.with("thread/resume", thread(json!({}))).with(
        "thread/turns/list",
        json!({ "data": [], "nextCursor": null, "backwardsCursor": null }),
    );
    (codex, answers)
}

fn offered() -> Option<CodexOfferedOrreryTools> {
    Some(CodexOfferedOrreryTools {
        read: false,
        peers: Some(peers()),
    })
}

#[test]
fn serves_and_answers_the_peer_tools_on_a_thread_this_session_started() {
    local(async {
        let (codex, answers) = calling();
        let s = scripted(codex);
        let session = open(&s, |o| o.orrery_tools = offered()).await.unwrap();
        assert_eq!(
            session.served_local_mcp_servers(),
            Some(vec!["orrery-peers".to_owned()])
        );
        prompt(&session, "go").await.unwrap();
        let answer = answers.at(0);
        assert_eq!(answer["success"], true);
        assert_contains(answer["contentItems"][0]["text"].as_str().unwrap(), "peer_send");
        session.close().await.unwrap();
    });
}

#[test]
fn neither_serves_nor_answers_them_on_a_resumed_thread_whose_retained_tools_orrery_cannot_verify() {
    local(async {
        let (codex, answers) = calling();
        let s = scripted(codex);
        let session = open(&s, |o| {
            o.resume_thread_id = Some("thr_1".to_owned());
            o.orrery_tools = offered();
        })
        .await
        .unwrap();
        assert!(s.peer().was_sent("thread/resume"));
        assert!(!s.peer().was_sent("thread/start"));
        // The same fact for delivery and dispatch: checkpoint-only, and a call is refused.
        assert_eq!(session.served_local_mcp_servers(), Some(Vec::new()));
        prompt(&session, "go").await.unwrap();
        assert_eq!(answers.at(0)["success"], false);
        assert!(!stringify(&answers.at(0)).contains("peer_send"));
        session.close().await.unwrap();
    });
}

#[test]
fn refuses_to_open_a_session_that_admits_the_read_without_its_record() {
    local(async {
        let s = scripted(base());
        let refused = open(&s, |o| {
            o.orrery_tools = Some(CodexOfferedOrreryTools {
                read: true,
                peers: None,
            });
        })
        .await;
        assert_fails(
            refused.map(drop),
            json!({ "code": "NOT_SUPPORTED", "details": { "reason": "codex-orrery-read-unrecorded" } }),
        );
        assert!(s.spawns().is_empty());
    });
}

#[test]
fn refuses_a_plan_that_came_with_the_end_of_its_turn() {
    local(async {
        let plan = |id: i64, turn_id: &str| {
            let params = json!({
                "threadId": "thr_1",
                "turnId": turn_id,
                "callId": "call_1",
                "namespace": "orrery",
                "tool": "update_plan",
                "arguments": { "entries": [{ "content": "one", "status": "pending" }] },
            });
            json!({ "id": id, "method": "item/tool/call", "params": params })
        };
        let s = scripted(playing(|_, _| {}, "none"));
        let session = open(&s, |o| o.orrery_tools = offered()).await.unwrap();
        let updates = Updates::of(&session);
        let turn = prompt(&session, "go");
        started(&s.peer(), 1).await;
        s.peer().say(plan(71, "turn_1"));
        assert_eq!(s.peer().replied(71).await["success"], true);
        assert_eq!(updates.kind("plan").len(), 1);
        let end = json!({ "id": "turn_1", "status": "completed", "error": null });
        let end = json!({ "method": "turn/completed", "params": { "threadId": "thr_1", "turn": end } });
        s.peer().say_line(&format!("{}\n{end}", plan(72, "turn_1")));
        turn.await.unwrap();
        assert_eq!(s.peer().replied(72).await["success"], false);
        assert_eq!(updates.kind("plan").len(), 1);
        session.close().await.unwrap();
    });
}
