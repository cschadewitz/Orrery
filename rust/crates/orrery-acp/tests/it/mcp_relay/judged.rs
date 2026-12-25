//! A relayed tool call, judged (#701 MCP class).

use std::cell::RefCell;
use std::rc::Rc;

use orrery_contracts::agents::{
    JudgeKinds, JudgePermission, PlainRuleJudgeInput, PlainRuleJudgeOutcome, PlainRuleOutcome, PlainRuleReasonCode,
    PlainRuleVerdict,
};
use orrery_model::permission::{JudgedDecision, JudgedKind};
use orrery_testkit::local;
use serde_json::{Value, json};

use super::setup::{Setup, refused, touched};

fn rule() -> Value {
    json!({
        "match": {},
        "mcp": { "server": "tools", "tool": "touch" },
        "judge": { "criterion": "Touching the tools server." },
    })
}

type Judged = Rc<RefCell<Vec<PlainRuleJudgeInput>>>;

fn judge(allows: bool) -> (JudgePermission, Judged) {
    let judged = Judged::default();
    let asked = judged.clone();
    let judge: JudgePermission = Rc::new(move |input, _| {
        let rule = input.rules[0].clone();
        asked.borrow_mut().push(input);
        let (outcome, verdict, reason) = if allows {
            let reason = PlainRuleReasonCode::MatchesCriterion;
            (PlainRuleOutcome::Allow, PlainRuleVerdict::Covered, reason)
        } else {
            let reason = PlainRuleReasonCode::OutsideCriterion;
            (PlainRuleOutcome::NoMatch, PlainRuleVerdict::NotCovered, reason)
        };
        let outcome = PlainRuleJudgeOutcome {
            outcome,
            verdict,
            rule_id: Some(rule.rule_id),
            rule_revision: Some(rule.rule_revision),
            reason_code: Some(reason),
            verdicts: Vec::new(),
            judge_config_ref: "judge-ref".to_owned(),
        };
        Box::pin(async { Ok(outcome) })
    });
    (judge, judged)
}

fn only_mcp(judge: JudgePermission) -> JudgeKinds {
    JudgeKinds {
        mcp: Some(judge),
        ..JudgeKinds::default()
    }
}

/// What a session with these rules and MCP judge answers a call of `touch`, where the person says no.
struct Outcome {
    answer: Value,
    called: usize,
    decisions: Vec<String>,
    /// What went with each ask.
    asked: Vec<Option<JudgedDecision>>,
}

async fn outcome(rule: Value, kinds: Option<JudgeKinds>) -> Outcome {
    let decisions: Rc<RefCell<Vec<String>>> = Rc::default();
    let asked: Rc<RefCell<Vec<Option<JudgedDecision>>>> = Rc::default();
    let (made, told) = (decisions.clone(), asked.clone());
    let relay = Setup {
        permissions: json!({ "default": "ask", "rules": [rule] }),
        also: Box::new(move |options, _| {
            options.judge_permission = Some(judge(true).0);
            options.judge_kinds = kinds;
            options.on_permission = Some(Rc::new(move |info| made.borrow_mut().push(info.decision)));
            options.ask_permission = Some(Rc::new(move |_, _, judged| {
                told.borrow_mut().push(judged);
                Box::pin(async { Ok(Some("reject".to_owned())) })
            }));
        }),
        ..Setup::default()
    };
    let relay = relay.open().await;
    relay.listed().await;
    let answer = relay.call("touch").await;
    let called = relay.called().len();
    relay.close().await;
    Outcome {
        answer,
        called,
        decisions: decisions.take(),
        asked: asked.take(),
    }
}

#[test]
fn is_allowed_once_by_a_judged_rule_naming_that_exact_tool_with_nobody_asked() {
    local(async {
        let (mcp, judged) = judge(true);
        let outcome = outcome(rule(), Some(only_mcp(mcp))).await;
        assert_eq!(outcome.answer, touched());
        assert!(outcome.asked.is_empty());
        assert!(outcome.decisions.iter().any(|decision| decision == "mcp:judged"));
        let judged = judged.borrow();
        let action = &judged[0].action;
        assert_eq!(action.kind, "other");
        let call = action.mcp.as_ref().expect("an MCP call");
        assert_eq!((&*call.server, &*call.tool), ("tools", "touch"));
    });
}

#[test]
fn asks_the_person_without_the_mcp_judge_or_on_the_judges_no() {
    local(async {
        let alone = outcome(rule(), None).await;
        refused(&alone.answer, "not allowed");
        assert_eq!(alone.asked, [None]);
        assert_eq!(alone.called, 0);

        let refusing = outcome(rule(), Some(only_mcp(judge(false).0))).await;
        refused(&refusing.answer, "not allowed");
        assert_eq!(refusing.asked.len(), 1);
        // The judge's no goes with the ask, so the person sees why it came to them (#701).
        let said = refusing.asked[0].as_ref().expect("what the judge said");
        assert_eq!(said.kind, Some(JudgedKind::Mcp));
        assert_eq!(said.verdict, "not-covered");
        assert_eq!(said.reason_code.as_deref(), Some("outside-criterion"));
        assert_eq!(refusing.called, 0);
    });
}

#[test]
fn is_never_judged_under_a_rule_that_names_it_only_by_title() {
    local(async {
        let (mcp, judged) = judge(true);
        let by_title = json!({
            "match": { "titlePattern": "^tools: touch$" },
            "judge": { "criterion": "Touching the tools server." },
        });
        let outcome = outcome(by_title, Some(only_mcp(mcp))).await;
        refused(&outcome.answer, "not allowed");
        assert!(judged.borrow().is_empty());
    });
}
