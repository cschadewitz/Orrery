//! Codex's own code review (#1176).

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::Result;
use orrery_contracts::agents::{AgentSession, CodeReviewTarget, PermissionInfo, PromptOptions, TurnResult};
use orrery_js::json::from_value;
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::asking::*;
use crate::codex_app_server_config::{CodexApprovalPolicy, CodexSandboxMode, CodexThreadPolicy};
use crate::codex_config_fixture::*;
use crate::codex_session_fixture::*;

const READ_ONLY: CodexThreadPolicy = CodexThreadPolicy {
    approval_policy: CodexApprovalPolicy::OnRequest,
    sandbox: CodexSandboxMode::ReadOnly,
};

/// A Codex whose review/start runs an inline review that writes up `findings`, after `during`.
fn reviewing<W: Future<Output = ()> + 'static>(
    findings: &'static str,
    during: impl Fn(Rc<Proc>, String) -> W + 'static,
) -> Answers {
    let read_only = ConfigRead {
        config: json!({ "sandbox_mode": "read-only" }),
        ..ConfigRead::default()
    };
    let count = Cell::new(0);
    base()
        .with("config/read", config_read(read_only))
        .with("thread/start", thread(json!({ "sandbox": { "type": "readOnly" } })))
        .on("review/start", move |_, peer| {
            let n = count.get() + 1;
            count.set(n);
            let turn_id = format!("turn_{n}");
            let (peer, during) = (peer.clone(), during(peer.clone(), turn_id.clone()));
            let answer = merged(in_progress(&turn_id), json!({ "reviewThreadId": "thr_1" }));
            orrery_base::spawn(async move {
                let item =
                    |kind: &str, review: &str| json!({ "type": kind, "id": format!("{kind}_{n}"), "review": review });
                started_item(&peer, &turn_id, item("enteredReviewMode", "current changes"));
                during.await;
                let wrote = |turn: &str, review: &str| {
                    let item = item("exitedReviewMode", review);
                    peer.notify(
                        "item/completed",
                        json!({ "threadId": "thr_1", "turnId": turn, "item": item }),
                    );
                };
                // Another turn's write-up is not this review's.
                wrote("turn_old", "from a turn Orrery cancelled");
                wrote(&turn_id, findings);
                completed(&peer, &turn_id);
            });
            Some(answer)
        })
}

async fn review(session: &Rc<dyn AgentSession>, target: Value) -> Result<TurnResult> {
    let options = PromptOptions {
        review: Some(from_value::<CodeReviewTarget>(target).expect("a review target")),
        ..PromptOptions::default()
    };
    prompt_with(session, "", options).await
}

fn uncommitted() -> Value {
    json!({ "type": "uncommittedChanges" })
}

#[track_caller]
fn assert_nothing_started(peer: &Proc) {
    assert!(!peer.was_sent("review/start"));
    assert!(!peer.was_sent("turn/start"));
}

#[test]
fn runs_review_start_inline_on_the_read_only_thread_and_returns_the_reviews_findings() {
    local(async {
        let s = scripted(reviewing("- [P1] off by one in src/a.ts:3", |_, _| async {}));
        let session = open(&s, |o| o.thread = READ_ONLY).await.unwrap();
        assert!(session.code_review());
        let done = review(&session, uncommitted()).await.unwrap();
        assert_eq!(done.stop_reason.as_str(), "end_turn");
        assert_eq!(done.final_answer.as_deref(), Some("- [P1] off by one in src/a.ts:3"));
        assert_eq!(
            s.peer().params("review/start"),
            json!({ "threadId": "thr_1", "target": uncommitted(), "delivery": "inline" })
        );
        assert!(!s.peer().was_sent("turn/start"));
        let branch = json!({ "type": "baseBranch", "branch": "main" });
        review(&session, branch.clone()).await.unwrap();
        review(&session, json!({ "type": "commit", "sha": "1a2b3c4d" }))
            .await
            .unwrap();
        let sent = s.peer().all("review/start");
        let targets: Vec<_> = sent.iter().map(|m| m["params"]["target"].clone()).collect();
        assert_eq!(
            targets,
            [
                uncommitted(),
                branch,
                json!({ "type": "commit", "sha": "1a2b3c4d", "title": null })
            ]
        );
        session.close().await.unwrap();
    });
}

/// A target of a kind Orrery does not know, which the TypeScript also refuses here, is not a
/// [`CodeReviewTarget`].
#[test]
fn refuses_a_review_in_a_session_that_can_write_one_asking_for_a_shape_and_a_malformed_target_sending_nothing() {
    local(async {
        let writable = scripted(base());
        let session = open(&writable, |_| {}).await.unwrap();
        let refused = failure(review(&session, uncommitted()).await);
        assert_eq!(refused.code().as_str(), "NOT_SUPPORTED");
        assert_contains(refused.message(), "runs only in a session opened read-only");
        session.close().await.unwrap();
        assert_nothing_started(&writable.peer());

        let s = scripted(reviewing("x", |_, _| async {}));
        let session = open(&s, |o| o.thread = READ_ONLY).await.unwrap();
        let shaped = PromptOptions {
            review: Some(CodeReviewTarget::UncommittedChanges),
            output_schema: json!({ "type": "object" }).as_object().cloned(),
            ..PromptOptions::default()
        };
        assert_fails(
            prompt_with(&session, "", shaped).await,
            json!({ "code": "NOT_SUPPORTED" }),
        );
        for target in [
            json!({ "type": "baseBranch", "branch": "--upload-pack=x" }),
            json!({ "type": "baseBranch", "branch": " " }),
            json!({ "type": "commit", "sha": "HEAD~1" }),
        ] {
            assert_fails(review(&session, target).await, json!({ "code": "NOT_SUPPORTED" }));
        }
        assert_nothing_started(&s.peer());
        session.close().await.unwrap();
    });
}

#[test]
fn declines_every_ask_of_a_review_whatever_the_policy_says_and_asks_no_person() {
    local(async {
        let person = Person::new();
        let s = scripted(reviewing("no findings", |peer, turn_id| async move {
            let ask = json!({
                "threadId": "thr_1",
                "turnId": turn_id,
                "itemId": "call_1",
                "startedAtMs": 1,
                "environmentId": "local",
                "command": "/bin/bash -lc 'touch src/a.ts'",
                "cwd": cwd(),
                "reason": "to fix it",
                "commandActions": [],
            });
            peer.ask("ask_1", COMMAND_ASK, ask).await;
        }));
        let decisions: Seen<PermissionInfo> = Seen::new();
        let seen = decisions.clone();
        let session = open(&s, |o| {
            o.agent = with_policy(json!({ "default": "allow" }));
            o.thread = READ_ONLY;
            o.ask_permission = person.says("accept");
            o.on_permission = Some(Rc::new(move |info| seen.push(info)));
        })
        .await
        .unwrap();
        review(&session, uncommitted()).await.unwrap();
        assert_eq!(s.peer().replied("ask_1").await, json!({ "decision": "decline" }));
        assert!(person.asked.is_empty());
        let decisions = decisions.all();
        let said: Vec<_> = decisions
            .iter()
            .map(|d| (d.title.as_str(), d.decision.as_str()))
            .collect();
        assert_eq!(said, [("", "codex:decline:review-is-read-only")]);
        session.close().await.unwrap();
    });
}

#[test]
fn ends_the_session_on_a_review_item_without_its_review() {
    local(async {
        let codex = reviewing("x", |_, _| async {}).on("review/start", |_, peer| {
            let peer = peer.clone();
            later(move || {
                let item = json!({ "type": "exitedReviewMode", "id": "r1" });
                peer.notify(
                    "item/completed",
                    json!({ "threadId": "thr_1", "turnId": "turn_1", "item": item }),
                );
            });
            Some(merged(in_progress("turn_1"), json!({ "reviewThreadId": "thr_1" })))
        });
        let s = scripted(codex);
        let session = open(&s, |o| o.thread = READ_ONLY).await.unwrap();
        let ended = failure(review(&session, uncommitted()).await);
        assert_contains(ended.message(), "exitedReviewMode item without its review");
        session.close().await.unwrap();
    });
}
