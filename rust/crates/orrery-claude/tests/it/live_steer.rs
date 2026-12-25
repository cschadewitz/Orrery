//! In-turn steering on the Claude Agent SDK route (#1854). From
//! packages/agents/test/claude-sdk-live-steer-1854.test.ts.

use std::rc::Rc;

use orrery_base::{ErrorCode, Promise, Result, json};
use orrery_claude::prewarm::SpareNeeds;
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{AgentSession, SteerFrom, SteerOptions, SteerOutcome, SteerResult, TurnResult};
use pretty_assertions::assert_eq;
use serde_json::Value;

use crate::stand::{Heard, Stand, begin, fails_as, stand, turn};
use crate::support::agent;

const LOG: &str = "stand-in.log";
const PEER: SteerOptions = SteerOptions {
    signal: None,
    from: SteerFrom::Peer,
    hold_for_next: false,
};

async fn open(s: &Stand, live_steer: bool) -> Rc<dyn AgentSession> {
    s.open_with(&[("STAND_IN_LOG", &s.dir.join(LOG))], |o| {
        o.agent = agent(json!({ "cancelGraceMs": 2_000, "permissions": { "default": "allow", "rules": [] } }));
        o.live_steer = live_steer;
    })
    .await
}

/// A `steerable` turn under way; `go` lets it reach its tool call.
struct UnderWay {
    done: Promise<Result<TurnResult>>,
    flag: String,
}

impl UnderWay {
    async fn start(s: &Stand, session: &Rc<dyn AgentSession>, how: &str) -> Self {
        let flag = s.dir.join("go");
        let _none = std::fs::remove_file(&flag);
        let heard = Heard::of(session);
        let done = begin(session, format!("steerable {flag} {how}").trim_end());
        heard.said("working", 1).await;
        UnderWay { done, flag }
    }

    fn go(&self) {
        std::fs::write(&self.flag, "").unwrap();
    }
}

fn steer(session: &Rc<dyn AgentSession>, text: &str, options: SteerOptions) -> Promise<Result<SteerResult>> {
    let (session, text) = (session.clone(), text.to_owned());
    Promise::spawn(async move { session.steering().expect("steering").steer(&text, options).await })
}

/// Lets a steer that was asked for reach the session before the turn goes on.
async fn asked() {
    tokio::task::yield_now().await;
}

/// What the steer hook answered after the turn's tool call.
fn post_tool_answers(s: &Stand) -> Vec<Value> {
    let hooks = s
        .log(LOG)
        .into_iter()
        .filter(|line| line.get("hook") == Some(&json!("PostToolUse")));
    hooks
        .flat_map(|mut line| match line.remove("answers") {
            Some(Value::Array(answers)) => answers,
            _ => line.remove("answer").into_iter().collect(),
        })
        .collect()
}

/// The user messages Claude Code was sent: the prompts.
fn user_messages(s: &Stand) -> Vec<Value> {
    let mut heard = s.logged(LOG, "in");
    heard.retain(|message| message["type"] == "user");
    heard
}

#[test]
fn has_no_steer_unless_opened_with_live_steer() {
    stand(async |s| assert!(open(s, false).await.steering().is_none()));
}

#[test]
fn hands_the_text_to_the_running_turn_at_its_next_tool_call_and_says_unknown() {
    // Claude Code never confirms it.
    stand(async |s| {
        let session = open(s, true).await;
        let under_way = UnderWay::start(s, &session, "").await;
        let text = "--- Messages from other agents ---\n| stop editing api.ts";
        let steered = steer(&session, text, PEER);
        asked().await;
        under_way.go();
        // The model answers after the hook, but nothing ties that answer to the hook's output.
        assert_eq!(steered.await.unwrap().outcome, SteerOutcome::Unknown);
        assert_eq!(under_way.done.await.unwrap().stop_reason, StopReason::EndTurn);
        let context = json!({
            "hookSpecificOutput": { "hookEventName": "PostToolUse", "additionalContext": text },
        });
        assert!(post_tool_answers(s).contains(&context));
        // One prompt went in: the steer was no second one.
        assert_eq!(user_messages(s).len(), 1);
    });
}

#[test]
fn frames_a_persons_words_as_guidance() {
    stand(async |s| {
        let session = open(s, true).await;
        let under_way = UnderWay::start(s, &session, "").await;
        let steered = steer(&session, "look at the failing test first", SteerOptions::default());
        asked().await;
        under_way.go();
        assert_eq!(steered.await.unwrap().outcome, SteerOutcome::Unknown);
        under_way.done.await.unwrap();
        let framed = "A person sent you this guidance while you work: look at the failing test first";
        assert!(json!(post_tool_answers(s)).to_string().contains(framed));
    });
}

#[test]
fn reports_unknown_too_when_the_turn_ends_right_after_the_hook_took_the_text() {
    stand(async |s| {
        let session = open(s, true).await;
        let under_way = UnderWay::start(s, &session, "lasttool").await;
        let steered = steer(&session, "peer block", PEER);
        asked().await;
        under_way.go();
        assert_eq!(steered.await.unwrap().outcome, SteerOutcome::Unknown);
        under_way.done.await.unwrap();
        // The hook did hand it over: whether the model saw it is what is unknown.
        assert!(json!(post_tool_answers(s)).to_string().contains("peer block"));
    });
}

#[test]
fn gives_a_peer_batch_back_when_the_turn_ends_with_no_further_tool_call() {
    stand(async |s| {
        let session = open(s, true).await;
        let under_way = UnderWay::start(s, &session, "notool").await;
        let steered = steer(&session, "peer block", PEER);
        asked().await;
        under_way.go();
        assert_eq!(steered.await.unwrap().outcome, SteerOutcome::NotSteered);
        under_way.done.await.unwrap();
        // Nothing held: the next prompt carries only its own text.
        turn(&session, "hello").await.unwrap();
        assert!(!json!(user_messages(s)).to_string().contains("peer block"));
        assert_eq!(post_tool_answers(s), Vec::<Value>::new());
    });
}

#[test]
fn holds_a_persons_guidance_for_the_next_prompt_when_the_turn_ends_first_or_none_runs() {
    stand(async |s| {
        let session = open(s, true).await;
        let under_way = UnderWay::start(s, &session, "notool").await;
        let steered = steer(&session, "smaller diff please", SteerOptions::default());
        asked().await;
        under_way.go();
        assert_eq!(steered.await.unwrap().outcome, SteerOutcome::NextPrompt);
        under_way.done.await.unwrap();
        let idle = steer(&session, "and add a test", SteerOptions::default())
            .await
            .unwrap();
        assert_eq!(idle.outcome, SteerOutcome::NextPrompt);
        let not_held = SteerOptions {
            hold_for_next: false,
            ..SteerOptions::default()
        };
        let idle = steer(&session, "ignored", not_held).await.unwrap();
        assert_eq!(idle.outcome, SteerOutcome::NotSteered);
        turn(&session, "hello").await.unwrap();
        let sent = user_messages(s).pop().unwrap().to_string();
        assert!(sent.contains("A person sent you this guidance while you work: smaller diff please"));
        assert!(sent.contains("A person sent you this guidance while you work: and add a test"));
        assert!(!sent.contains("ignored"));
    });
}

#[test]
fn refuses_empty_text_and_a_closed_session() {
    stand(async |s| {
        let session = open(s, true).await;
        let empty = steer(&session, "   ", SteerOptions::default()).await;
        fails_as(empty, ErrorCode::NotSupported, "");
        session.close().await.unwrap();
        let late = steer(&session, "late", SteerOptions::default()).await;
        fails_as(late, ErrorCode::RunState, "");
    });
}

#[test]
fn never_takes_a_prewarmed_spare_whose_hooks_only_observe() {
    let needs = SpareNeeds {
        live_steer: true,
        ..SpareNeeds::default()
    };
    assert!(needs.ineligible().unwrap().contains("running turn"));
}
