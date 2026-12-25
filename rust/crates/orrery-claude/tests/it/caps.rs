//! Turn and budget caps on the Claude Agent SDK route (#1138). From
//! packages/agents/test/claude-sdk-caps-1138.test.ts.

use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, json};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::AgentSession;
use pretty_assertions::assert_eq;
use serde_json::Value;

use crate::stand::{Stand, failure, shown, stand, turn};
use crate::support::agent;

const LOG: &str = "log.jsonl";
/// What the stand-in's result says when a cap ends a turn.
const CLI_TEXT: &str = "SENTINEL";

async fn open(s: &Stand, claude_code: Value) -> Rc<dyn AgentSession> {
    s.open_with(&[("STAND_IN_LOG", &s.dir.join(LOG))], |o| {
        o.agent = agent(json!({ "cancelGraceMs": 2_000, "claudeCode": claude_code }));
    })
    .await
}

async fn capped(session: &Rc<dyn AgentSession>, prompt: &str) -> OrreryError {
    let error = failure(turn(session, prompt).await);
    assert!(error.is(ErrorCode::AgentCapReached), "{error:?}");
    assert!(!shown(&error).contains(CLI_TEXT), "{error:?}");
    error
}

#[test]
fn stops_a_prompt_after_two_turns_with_the_turn_cap_and_the_usage_so_far() {
    stand(async |s| {
        let session = open(s, json!({ "maxTurns": 2 })).await;
        let error = capped(&session, "loop 5").await;
        assert!(s.argv(LOG)[0].contains(&"--max-turns=2".to_owned()));
        assert_eq!(
            json!(error.details()),
            json!({ "agentId": "claude-sdk", "reason": "turn-cap", "maxTurns": 2, "turns": 2, "costUsd": 0.02 })
        );
        assert_eq!(
            error.message(),
            "agent claude-sdk: Claude reached the turn cap (2 turns), so the step ended; estimated spend so far $0.0200."
        );
        // The session goes on: the cap ended a turn, not the session.
        let next = turn(&session, "loop 1").await.unwrap();
        assert_eq!(next.stop_reason, StopReason::EndTurn);
    });
}

#[test]
fn reports_a_budget_cap_hit_with_the_spend() {
    stand(async |s| {
        let session = open(s, json!({ "maxBudgetUsd": 0.025 })).await;
        let error = capped(&session, "loop 5").await;
        assert!(s.argv(LOG)[0].contains(&"--max-budget-usd=0.025".to_owned()));
        assert_eq!(
            json!(error.details()),
            json!({
                "agentId": "claude-sdk",
                "reason": "budget-cap",
                "maxBudgetUsd": 0.025,
                "turns": 3,
                "costUsd": 0.03,
            })
        );
        assert_eq!(
            error.message(),
            "agent claude-sdk: Claude reached the budget cap ($0.0250), so the step ended; estimated spend $0.0300."
        );
    });
}

#[test]
fn counts_the_budget_across_the_sessions_prompts_as_claude_code_does() {
    stand(async |s| {
        let session = open(s, json!({ "maxBudgetUsd": 1.5 })).await;
        let first = turn(&session, "loop 2 0.5").await.unwrap();
        assert_eq!(first.stop_reason, StopReason::EndTurn);
        let error = capped(&session, "loop 2 0.5").await;
        let said = ["reason", "maxBudgetUsd", "turns", "costUsd"].map(|name| error.detail(name).cloned().unwrap());
        assert_eq!(json!(said), json!(["budget-cap", 1.5, 2, 2]));
        assert!(error.message().contains("budget cap ($1.50)"), "{error:?}");
    });
}

#[test]
fn passes_no_caps_when_none_are_set_and_a_prompt_runs_to_its_end() {
    stand(async |s| {
        let session = open(s, json!({})).await;
        assert_eq!(turn(&session, "loop 4").await.unwrap().stop_reason, StopReason::EndTurn);
        let argv = &s.argv(LOG)[0];
        let caps = argv
            .iter()
            .filter(|a| a.starts_with("--max-turns") || a.starts_with("--max-budget-usd"));
        assert_eq!(caps.count(), 0);
        // A turn limit Orrery did not set is not reported as a cap (#1120's behaviour stands).
        let limited = turn(&session, "maxturns").await.unwrap();
        assert_eq!(limited.stop_reason, StopReason::MaxTurnRequests);
    });
}
