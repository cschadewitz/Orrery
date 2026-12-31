//! `maxTurns` and `maxBudgetUsd` (#1138), as Claude Code applies them.

use orrery_base::{ErrorCode, OrreryError, json};
use orrery_contracts::acp::StopReason;
use orrery_js::json::Value;
use pretty_assertions::assert_eq;

use crate::model::again_and_again;
use crate::place::{Place, Updates, close, prompt, real, refusal};

fn reading(p: &Place) -> String {
    again_and_again("Read", json!({ "file_path": p.at("workspace/notes.txt") }))
}

fn detail(refused: &OrreryError, name: &str) -> Value {
    assert!(refused.is(ErrorCode::AgentCapReached), "{refused:?}");
    refused.detail(name).cloned().unwrap_or_default()
}

#[test]
fn stops_each_prompt_of_a_session_at_max_turns_a_follow_up_prompt_included() {
    real(async |p| {
        let session = p.open(p.options(json!({ "claudeCode": { "maxTurns": 2 } }))).await;
        // The follow-up in the same session gets the cap again, counted from its own start.
        for said in ["keep reading", "go on"] {
            let before = p.model.count();
            let capped = refusal(&session, &format!("{said} {}", reading(p))).await;
            let why = ["reason", "maxTurns", "turns"].map(|name| detail(&capped, name));
            assert_eq!(why, [json!("turn-cap"), json!(2), json!(2)]);
            assert_eq!(p.model.count() - before, 2);
        }
        close(session).await;
    });
}

/// What the session has spent, by the last update that says so.
fn spend(updates: &Updates) -> f64 {
    let raw = updates.raw();
    let mut latest_first = raw.iter().rev().filter_map(|raw| raw["cost"]["amount"].as_f64());
    latest_first.next().expect("a cost")
}

#[track_caller]
fn assert_close(left: f64, right: f64) {
    assert!((left - right).abs() < 5e-7, "{left} is not {right}");
}

#[test]
fn counts_max_budget_usd_across_a_sessions_prompts_and_the_call_that_crosses_it_is_spent() {
    real(async |p| {
        // One priced call's estimate, measured on an uncapped session.
        let measure = p.open(p.options(json!({}))).await;
        let updates = Updates::of(&measure);
        let turn = prompt(&measure, "price this TOKENS:200000").await;
        assert_eq!(turn.stop_reason, StopReason::EndTurn);
        let one = spend(&updates);
        assert!(one > 0.0);
        close(measure).await;

        // A budget of one and a half calls: the first prompt (one call) stays under it.
        let budget = (one * 1.5 * 1e6).round() / 1e6;
        let session = p
            .open(p.options(json!({ "claudeCode": { "maxBudgetUsd": budget } })))
            .await;
        let updates = Updates::of(&session);
        let turn = prompt(&session, "first TOKENS:200000").await;
        assert_eq!(turn.stop_reason, StopReason::EndTurn);
        assert_close(spend(&updates), one);
        // The follow-up does not start from zero: its first call takes the session past the budget, that
        // call is spent, and the turn ends on the cap with the spend reported.
        let before = p.model.count();
        let capped = refusal(&session, &format!("again {}", reading(p))).await;
        assert_eq!(detail(&capped, "reason"), "budget-cap");
        assert_eq!(detail(&capped, "maxBudgetUsd"), json!(budget));
        let spent = detail(&capped, "costUsd").as_f64().unwrap();
        assert!(spent > budget);
        assert_close(spent, 2.0 * one);
        assert_eq!(p.model.count() - before, 1);
        close(session).await;
    });
}
