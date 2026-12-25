//! The judge's advice on a delegated task (#1187).

use std::rc::Rc;

use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{
    JudgeKinds, PermissionInfo, PlainRuleJudgeInput, PlainRuleJudgeOutcome, PlainRuleOutcome, PlainRuleReasonCode,
    PlainRuleVerdict, PromptOptions, TurnContext,
};
use orrery_js::json::parse;
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::asking::*;
use crate::codex_session_fixture::*;

const ADVISED: &str = "prompt:judged:advisory";

fn step() -> TurnContext {
    TurnContext {
        run_id: "run_1".to_owned(),
        step_run_id: "step_1".to_owned(),
        delegation_id: "step_1".to_owned(),
        node_id: "n".to_owned(),
        attempt: 1,
        task: "Fix the failing test".to_owned(),
        ..TurnContext::default()
    }
}

/// A run's first prompt.
struct Run {
    /// Whether another daemon delegated the run.
    delegated: bool,
    turn: Option<TurnContext>,
    rules: Value,
}

impl Default for Run {
    fn default() -> Self {
        let criterion = json!({ "criterion": "A task about this repository." });
        Run {
            delegated: true,
            turn: Some(step()),
            rules: json!([{ "match": {}, "advice": "incomingPrompts", "judge": criterion }]),
        }
    }
}

impl Run {
    /// Prompt under a judge that finds the task outside its rule: what it was asked, and what was
    /// recorded.
    async fn go(self) -> (Seen<PlainRuleJudgeInput>, Vec<PermissionInfo>) {
        let asked = Seen::new();
        let prompt_judge = judging(&asked, |input| PlainRuleJudgeOutcome {
            outcome: PlainRuleOutcome::Advise,
            verdict: PlainRuleVerdict::NotCovered,
            rule_id: Some(input.rules[0].rule_id.clone()),
            rule_revision: Some(input.rules[0].rule_revision.clone()),
            reason_code: Some(PlainRuleReasonCode::OutsideCriterion),
            verdicts: Vec::new(),
            judge_config_ref: "judge-ref".to_owned(),
        });
        let decisions: Seen<PermissionInfo> = Seen::new();
        let decided = decisions.clone();
        let s = scripted(turns(|peer, id| completed(peer, id)));
        let session = open(&s, |o| {
            o.agent = with_policy(json!({ "default": "ask", "rules": self.rules }));
            o.judge_permission = idle_judge();
            o.judge_kinds = JudgeKinds {
                prompt: prompt_judge,
                ..JudgeKinds::default()
            };
            o.delegated_prompts = self.delegated;
            o.on_permission = Some(Rc::new(move |info| decided.push(info)));
        })
        .await
        .unwrap();
        let options = PromptOptions {
            turn: self.turn.map(Rc::new),
            ..PromptOptions::default()
        };
        let done = prompt_with(&session, "go", options).await.unwrap();
        assert_eq!(done.stop_reason, StopReason::EndTurn);
        // The advice is recorded beside the turn, not waited for by it: give it a moment to land.
        settle().await;
        session.close().await.unwrap();
        assert_eq!(s.peer().count("turn/start"), 1);
        (asked, decisions.all())
    }
}

#[test]
fn records_the_advice_on_the_steps_task_beside_its_first_turn_and_the_turn_goes_ahead_whatever_it_says() {
    local(async {
        let (asked, decisions) = Run::default().go().await;
        // Inert evidence check: the task as the template rendered it, and where it came from; never the prompt sent.
        let evidence = asked.at(0).action.advice.expect("the evidence").evidence;
        assert_eq!(
            parse(&evidence).unwrap(),
            json!({ "from": "delegation", "task": "Fix the failing test" })
        );
        assert!(!evidence.contains("go"));
        let advice = decisions
            .iter()
            .find(|info| info.decision == ADVISED)
            .expect("the advice");
        let judge = advice
            .rule
            .as_ref()
            .and_then(|rule| rule.judge.as_ref())
            .expect("a judge");
        assert_eq!(judge.kind.map(|kind| kind.as_str()), Some("prompt"));
        assert_eq!(judge.advisory, Some(true));
        assert_eq!(judge.verdict, "not-covered");
    });
}

#[test]
fn asks_nothing_of_a_run_not_delegated_a_follow_up_turn_a_protected_task_or_with_no_rule_naming_the_kind() {
    local(async {
        let own = Run {
            delegated: false,
            ..Run::default()
        };
        let follow_up = Run {
            turn: Some(TurnContext { follow_up: 1, ..step() }),
            ..Run::default()
        };
        let protected = Run {
            turn: Some(TurnContext {
                sensitive: true,
                ..step()
            }),
            ..Run::default()
        };
        let no_rule = Run {
            rules: json!([]),
            ..Run::default()
        };
        let no_step = Run {
            turn: None,
            ..Run::default()
        };
        for run in [own, follow_up, protected, no_rule, no_step] {
            let (asked, decisions) = run.go().await;
            assert!(asked.is_empty());
            assert!(!decisions.iter().any(|info| info.decision == ADVISED));
        }
    });
}
