//! The advice kinds (#1151, #1152): a judged rule whose `advice` names a kind of ask gets the judge's
//! recommendation on that ask, built from Orrery's own description of it. It never allows: the judge's covered
//! verdict is `advise`, and the lane only reports it. Shared by the Claude SDK and Codex routes; each route decides
//! where it shows it.
//!
//! Ported from packages/agents/test/judged-advice-1151.test.ts. What its real judge answers is in orrery-judge.

use std::rc::Rc;

use orrery_contracts::agents::{PlainRuleAdvice, PlainRuleJudgeOutcome, PlainRuleOutcome};
use orrery_guards::judged_lane::{AdviceAsk, JudgedAdvice, JudgedLaneOptions, Redact, judged_lane};
use orrery_guards::policy_call::PolicyCall;
use orrery_model::JUDGED_PERMISSION_RULE_SCHEMA;
use orrery_model::permission::{JudgedAdviceKind, JudgedDecision, JudgedKind, PermissionPolicy};

use crate::common::*;
use crate::judges::*;

fn plan_rule() -> Value {
    json!({ "match": {}, "advice": "plans", "judge": { "criterion": "The plan does what the task asks." } })
}

/// A judge that only advises, as the real one does for these classes.
fn advising() -> Rc<FakeJudge> {
    FakeJudge::saying(|covered| {
        Ok(PlainRuleJudgeOutcome {
            outcome: PlainRuleOutcome::Advise,
            ..covered
        })
    })
}

async fn advise(
    judge: &Rc<FakeJudge>,
    redact: Redact,
    policy: &PermissionPolicy,
    about: JudgedAdviceKind,
    evidence: Value,
) -> Option<JudgedDecision> {
    let ask = AdviceAsk {
        about,
        title: "Approve a plan".into(),
        evidence: evidence.as_object().expect("an object").clone(),
    };
    let advice = JudgedAdvice {
        judge: judge.judge(),
        redact,
    };
    advice.advise(policy, &ask, &signal()).await
}

/// The note on a plan that was not sent.
fn not_sent() -> JudgedDecision {
    JudgedDecision {
        kind: Some(JudgedKind::Plan),
        advisory: true,
        verdict: "outside-envelope".into(),
        ..Default::default()
    }
}

#[test]
fn parses_only_with_an_empty_match_and_never_with_mcp() {
    let accepts = |key: &str, value: Value| {
        let mut rule = plan_rule();
        rule[key] = value;
        JUDGED_PERMISSION_RULE_SCHEMA.read::<Value>(&rule).is_ok()
    };
    assert!(accepts("match", json!({})));
    assert!(!accepts("match", json!({ "kind": "edit" })));
    assert!(!accepts("mcp", json!({ "server": "s", "tool": "t" })));
    assert!(!accepts("network", json!({})));
    assert!(!accepts("advice", json!("other")));
}

#[tokio::test]
async fn asks_only_the_rules_naming_the_kind_with_orrerys_description_and_marks_the_verdict_advisory() {
    local(async {
        let policy = policy_of(json!([
            plan_rule(),
            { "match": {}, "advice": "elicitations", "judge": { "criterion": "Forms asking for passwords." } },
        ]))
        .await;
        let judge = advising();
        let evidence = json!({ "task": "Fix the bug", "plan": "1. Fix it" });
        let said = advise(&judge, same(), &policy, JudgedAdviceKind::Plans, evidence)
            .await
            .expect("advice");
        assert_eq!(
            (
                said.kind,
                said.advisory,
                said.verdict.as_str(),
                said.reason_code.as_deref()
            ),
            (Some(JudgedKind::Plan), true, "covered", Some("matches-criterion"))
        );
        {
            let asked = judge.asked.borrow();
            let criteria: Vec<_> = asked[0].rules.iter().map(|rule| rule.criterion.as_str()).collect();
            assert_eq!(criteria, ["The plan does what the task asks."]);
            let action = &asked[0].action;
            assert_eq!(
                (action.kind.as_str(), action.title.as_str()),
                ("plan", "Approve a plan")
            );
            assert_eq!(
                action.advice,
                Some(PlainRuleAdvice {
                    about: "plan".into(),
                    evidence: r#"{"task":"Fix the bug","plan":"1. Fix it"}"#.into(),
                })
            );
        }
        // No rule for the kind: nothing is sent.
        let prompt = json!({ "prompt": "hi" });
        assert_eq!(
            advise(&judge, same(), &policy, JudgedAdviceKind::IncomingPrompts, prompt).await,
            None
        );
        assert_eq!(judge.calls(), 1);
    })
    .await;
}

#[tokio::test]
async fn never_sends_evidence_holding_a_session_secret() {
    local(async {
        let policy = policy_of(json!([plan_rule()])).await;
        let judge = advising();
        let evidence = json!({ "plan": "use hunter2" });
        let said = advise(&judge, hiding("hunter2"), &policy, JudgedAdviceKind::Plans, evidence).await;
        assert_eq!(said, Some(not_sent()));
        assert_eq!(judge.calls(), 0);
    })
    .await;
}

#[tokio::test]
async fn does_not_send_evidence_longer_than_the_judge_reads_whole() {
    local(async {
        let policy = policy_of(json!([plan_rule()])).await;
        let judge = advising();
        let evidence = json!({ "plan": "x".repeat(5_000) });
        let said = advise(&judge, same(), &policy, JudgedAdviceKind::Plans, evidence).await;
        assert_eq!(said, Some(not_sent()));
        assert_eq!(judge.calls(), 0);
    })
    .await;
}

#[tokio::test]
async fn is_never_read_by_the_read_lane() {
    local(async {
        let policy = policy_of(json!([plan_rule()])).await;
        let judge = advising();
        let lane = judged_lane(JudgedLaneOptions {
            judge: judge.judge(),
            command: None,
            reload: still(&policy),
            reads: true,
            local_host: true,
            io: None,
            redact: same(),
        });
        let call = PolicyCall {
            title: "Read a".into(),
            kind: "read".into(),
            locations: vec!["/tmp/a".into()],
            ..Default::default()
        };
        let explained = lane
            .decide(&policy, &call, Some(&within("/tmp")), &signal(), None)
            .await
            .unwrap();
        assert_eq!(explained.judged, None);
        assert_eq!(judge.calls(), 0);
    })
    .await;
}
