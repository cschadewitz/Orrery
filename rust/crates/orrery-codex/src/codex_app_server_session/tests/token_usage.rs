//! Token usage (#345).

use std::rc::Rc;

use orrery_js::json::to_value;
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use crate::codex_session_fixture::*;

/// Codex's news of the thread's totals after this many model calls.
fn used(peer: &Proc, times: i64) {
    let counts = |times: i64| {
        json!({
            "totalTokens": 1050 * times,
            "inputTokens": 1000 * times,
            "cachedInputTokens": 800 * times,
            "cacheWriteInputTokens": 100 * times,
            "outputTokens": 50 * times,
            "reasoningOutputTokens": 20 * times,
        })
    };
    let window = (times == 1).then_some(272_000);
    let usage = json!({ "total": counts(times), "last": counts(1), "modelContextWindow": window });
    peer.notify(
        "thread/tokenUsage/updated",
        json!({ "threadId": "thr_1", "turnId": "turn_1", "tokenUsage": usage }),
    );
}

/// What the session's one turn said, as a run's log keeps it.
async fn run(play: impl Fn(&Rc<Proc>) + 'static, status: &'static str) -> Vec<Value> {
    let s = scripted(playing(move |peer, _| play(peer), status));
    let session = open(&s, |_| {}).await.unwrap();
    let said = Seen::new();
    let heard = said.clone();
    let _listening = session.on_update(Box::new(move |event| heard.push(to_value(&event.summary))));
    let ended = prompt(&session, "go").await;
    assert_eq!(ended.is_err(), status == "failed");
    session.close().await.unwrap();
    said.all()
}

#[test]
fn logs_the_threads_running_totals_once_a_turn_however_many_model_calls_it_made() {
    local(async {
        let twice = |peer: &Rc<Proc>| {
            used(peer, 1);
            used(peer, 2);
        };
        assert_eq!(
            run(twice, "completed").await,
            [json!({
                "kind": "usage_update",
                // Codex did not say how large the context window is.
                "text": "1,050 context tokens used",
                "tokens": { "input": 2000, "cachedInput": 1600, "cacheWrite": 200, "output": 100 },
            })]
        );
        let once = run(|peer| used(peer, 1), "completed").await;
        assert_eq!(once.len(), 1);
        assert_eq!(once[0]["text"], "1,050 of 272,000 context tokens used");
    });
}

#[test]
fn keeps_what_a_failed_turn_used_and_says_nothing_for_a_turn_that_reported_none() {
    local(async {
        let failed = run(|peer| used(peer, 1), "failed").await;
        assert_eq!(failed.len(), 1);
        assert_has(&failed[0], json!({ "tokens": { "input": 1000, "output": 50 } }));
        assert_eq!(run(|_| {}, "completed").await, Vec::<Value>::new());
    });
}

#[test]
fn says_the_totals_leave_work_out_once_codex_started_a_subagent() {
    local(async {
        let said = run(
            |peer| {
                let activity = json!({
                    "type": "subAgentActivity",
                    "id": "i1",
                    "kind": "started",
                    "agentThreadId": "thr_2",
                    "agentPath": "/root/a",
                });
                peer.notify(
                    "item/completed",
                    json!({ "threadId": "thr_1", "turnId": "turn_1", "item": activity }),
                );
                used(peer, 1);
            },
            "completed",
        )
        .await;
        assert_eq!(said.len(), 1);
        assert_has(&said[0], json!({ "tokens": { "input": 1000, "partial": true } }));
    });
}
