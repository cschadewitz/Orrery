//! Resuming a thread.

use std::rc::Rc;

use orrery_contracts::agents::SessionUpdateEvent;
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::*;
use crate::codex_app_server_session::items::codex_history_updates;
use crate::codex_app_server_session::options::CodexSessionContinuity;

/// The saved turns of a thread, in two pages.
fn history(request: &Value) -> Value {
    let user = |text: &str| {
        json!({
            "type": "userMessage",
            "id": format!("u-{text}"),
            "clientId": null,
            "content": [{ "type": "text", "text": text, "text_elements": [] }],
        })
    };
    if request["params"].get("cursor").is_none() {
        let thought = json!({ "type": "reasoning", "id": "r", "summary": ["hm"], "content": [] });
        let command = json!({
            "type": "commandExecution",
            "id": "c1",
            "command": "/bin/bash -lc 'ls'",
            "cwd": cwd(),
            "commandActions": [{ "type": "unknown", "command": "ls" }],
            "status": "completed",
            "aggregatedOutput": "a\n",
            "exitCode": 0,
        });
        let turn = json!({ "id": "t1", "status": "completed", "items": [user("first"), thought, command] });
        return json!({ "data": [turn], "nextCursor": "p2" });
    }
    assert_eq!(request["params"]["cursor"], "p2");
    let said = json!({ "type": "agentMessage", "id": "m", "text": "done" });
    let turn = json!({ "id": "t2", "status": "completed", "items": [said, user("second")] });
    json!({ "data": [turn], "nextCursor": null })
}

/// What `on_session_continuity` was told.
fn continuity(o: &mut OpenCodexAppServerSessionOptions) -> Seen<CodexSessionContinuity> {
    let told = Seen::new();
    let telling = told.clone();
    o.on_session_continuity = Some(Rc::new(move |how| telling.push(how)));
    told
}

#[test]
fn resumes_with_orrerys_policy_and_replays_the_history_page_by_page_before_the_session_is_returned() {
    local(async {
        let s = servers(|_| serving().on("thread/turns/list", |request, _| Some(history(request))));
        let events: Seen<SessionUpdateEvent> = Seen::new();
        let seen = events.clone();
        let mut told = Seen::new();
        let session = opened(&s, |o| {
            o.resume_thread_id = Some("thr_old".to_owned());
            o.on_update = Some(Rc::new(move |event| seen.push(event.clone())));
            told = continuity(o);
        })
        .await
        .unwrap();
        assert_eq!(session.acp_session_id(), "thr_old");
        assert_eq!(told.all(), [CodexSessionContinuity::Loaded]);
        let expected = [
            &["initialize", "initialized", "account/read"][..],
            &CHECKS,
            &["thread/resume", "thread/turns/list", "thread/turns/list"],
            &CHECKS,
            &["mcpServerStatus/list", "model/list"],
        ];
        assert_eq!(s.proc(0).methods(), expected.concat());
        assert_has(
            &s.proc(0).params("thread/resume"),
            json!({
                "threadId": "thr_old",
                "approvalsReviewer": "user",
                "approvalPolicy": "on-request",
                "sandbox": "workspace-write",
                "excludeTurns": true,
            }),
        );
        let pages: Vec<_> = s
            .proc(0)
            .all("thread/turns/list")
            .iter()
            .map(|m| m["params"].clone())
            .collect();
        let first = json!({ "threadId": "thr_old", "sortDirection": "asc", "itemsView": "full", "limit": 50 });
        assert_eq!(pages, [first.clone(), merged(first, json!({ "cursor": "p2" }))]);
        let events: Vec<_> = events
            .all()
            .into_iter()
            .map(|event| {
                assert_eq!(event.session_id, "thr_old");
                let summary = event.summary;
                json!([summary.kind, summary.status, summary.text])
            })
            .collect();
        assert_eq!(
            events,
            [
                json!(["user_message_chunk", null, "first"]),
                json!(["agent_thought_chunk", null, "hm"]),
                json!(["tool_call", "in_progress", null]),
                json!(["tool_call_update", "completed", null]),
                json!(["agent_message_chunk", null, "done"]),
                json!(["user_message_chunk", null, "second"]),
            ]
        );
        session.close().await.unwrap();
    });
}

/// An app-server that has no thread to resume.
fn forgetful() -> Answers {
    serving().on("thread/resume", |request, peer| {
        peer.refuse(request, -32600, "no rollout found for thread id thr_old");
        None
    })
}

fn required(o: &mut OpenCodexAppServerSessionOptions) {
    o.resume_thread_id = Some("thr_old".to_owned());
    o.require_context_recovery = true;
}

#[test]
fn starts_a_new_thread_when_the_resume_is_refused_unless_recovery_is_required() {
    local(async {
        let s = servers(|_| forgetful());
        let mut told = Seen::new();
        let session = opened(&s, |o| {
            o.resume_thread_id = Some("thr_old".to_owned());
            told = continuity(o);
        })
        .await
        .unwrap();
        assert_eq!(session.acp_session_id(), "thr_1");
        assert_eq!(told.all(), [CodexSessionContinuity::LoadFailed]);
        session.close().await.unwrap();

        let s = servers(|_| forgetful());
        let error = failure(opened(&s, required).await);
        assert_has(
            &error_json(&error),
            json!({ "code": "AGENT_PROTOCOL", "details": { "contextRecoveryReason": "load-failed" } }),
        );
        // provider text stays out of the failure
        assert!(!error.message().contains("rollout"));
        assert!(!s.proc(0).was_sent("thread/start"));
        assert!(s.proc(0).was_killed());
    });
}

#[test]
fn does_not_resume_a_thread_whose_history_is_malformed_or_one_resumed_with_another_policy() {
    fn malformed() -> Answers {
        let turn = json!({ "id": "t", "items": [{ "type": "agentMessage", "id": "m" }] });
        serving().with("thread/turns/list", json!({ "data": [turn], "nextCursor": null }))
    }
    fn endless() -> Answers {
        serving().with("thread/turns/list", json!({ "data": [], "nextCursor": "same" }))
    }
    fn unasked() -> Answers {
        let never = thread_of("thr_old", json!({ "approvalPolicy": "never" }));
        serving().with("thread/resume", never)
    }
    local(async {
        for codex in [malformed as fn() -> Answers, endless, unasked] {
            let s = servers(move |_| codex());
            let refused = opened(&s, required).await;
            assert_fails(
                refused.map(drop),
                json!({ "details": { "contextRecoveryReason": "load-failed" } }),
            );
        }
        // without the requirement, a new thread is started instead
        let s = servers(|_| unasked());
        let session = opened(&s, |o| o.resume_thread_id = Some("thr_old".to_owned()))
            .await
            .unwrap();
        assert_eq!(session.acp_session_id(), "thr_1");
        session.close().await.unwrap();
    });
}

#[test]
fn asks_for_a_thread_id_before_starting_anything_when_recovery_is_required() {
    local(async {
        let s = servers(|_| serving());
        let refused = opened(&s, |o| o.require_context_recovery = true).await;
        assert_fails(
            refused.map(drop),
            json!({ "code": "CONFIG_INVALID", "details": { "contextRecoveryReason": "missing-thread-id" } }),
        );
        assert!(s.spawns().is_empty());
    });
}

#[test]
fn maps_saved_items_as_a_live_run_reported_them() {
    let kinds = |item: Value| -> Vec<String> {
        let updates = codex_history_updates(&item);
        updates
            .iter()
            .map(|update| orrery_js::json::to_value(update)["sessionUpdate"].to_string())
            .collect()
    };
    let none: [String; 0] = [];
    assert_eq!(kinds(json!({ "type": "agentMessage", "id": "m", "text": "" })), none);
    let image = json!({ "type": "localImage", "path": "/x" });
    let shown = json!({ "type": "userMessage", "id": "u", "clientId": null, "content": [image] });
    assert_eq!(kinds(shown), none);
    assert_eq!(kinds(json!({ "type": "contextCompaction", "id": "c" })), none);
    assert_eq!(
        kinds(json!({ "type": "webSearch", "id": "w", "query": "q" })),
        [r#""tool_call""#, r#""tool_call_update""#]
    );
}
