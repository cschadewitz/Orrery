//! What the suites about Orrery's decisions share: a judge that answers what it is told, a session's people
//! with what they were asked, and a turn that can end.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::{AbortController, silent_logger};
use orrery_claude::permission_bridge::{ClaudeSdkLiveTurn, ClaudeSdkPermissionBridgeOptions};
use orrery_contracts::acp::RequestPermissionRequest;
use orrery_contracts::agents::model::{PermissionDecision, PermissionPolicy};
use orrery_contracts::agents::{
    AskPermission, JudgePermission, JudgedDecision, PermissionInfo, PlainRuleJudgeInput, PlainRuleJudgeOutcome,
    PlainRuleOutcome, PlainRuleReasonCode, PlainRuleVerdict,
};
use orrery_guards::judged_lane::ReloadPolicy;
use orrery_js::json::{from_value, parse};
use serde_json::Value;

use crate::stand::Stand;

/// What a judge says of every call it is shown, by the first rule it was sent.
#[derive(Clone, Copy)]
pub enum Says {
    Allow,
    /// Covered too, by a judge that only advises.
    Advise,
    NoMatch,
}

/// A judge that keeps what it was shown.
pub struct FakeJudge {
    says: Says,
    shown: RefCell<Vec<PlainRuleJudgeInput>>,
}

impl FakeJudge {
    pub fn new(says: Says) -> Rc<Self> {
        let shown = RefCell::default();
        Rc::new(FakeJudge { says, shown })
    }

    pub fn permission(self: &Rc<Self>) -> Option<JudgePermission> {
        let judge = self.clone();
        Some(Rc::new(move |input, _| {
            let outcome = judge.says.about(&input);
            judge.shown.borrow_mut().push(input);
            Box::pin(async { Ok(outcome) })
        }))
    }

    pub fn calls(&self) -> usize {
        self.shown.borrow().len()
    }

    #[track_caller]
    pub fn first(&self) -> PlainRuleJudgeInput {
        self.shown.borrow().first().expect("a judged call").clone()
    }

    /// The advice class the judge was first asked about, and Orrery's description of the ask.
    #[track_caller]
    pub fn evidence(&self) -> (String, Value) {
        let advice = self.first().action.advice.expect("a class that advises");
        (advice.about, parse(&advice.evidence).unwrap())
    }
}

impl Says {
    fn about(self, input: &PlainRuleJudgeInput) -> PlainRuleJudgeOutcome {
        let covered = (PlainRuleVerdict::Covered, PlainRuleReasonCode::MatchesCriterion);
        let (outcome, (verdict, reason)) = match self {
            Says::Allow => (PlainRuleOutcome::Allow, covered),
            Says::Advise => (PlainRuleOutcome::Advise, covered),
            Says::NoMatch => {
                let outside = (PlainRuleVerdict::NotCovered, PlainRuleReasonCode::OutsideCriterion);
                (PlainRuleOutcome::NoMatch, outside)
            }
        };
        let rule = &input.rules[0];
        PlainRuleJudgeOutcome {
            outcome,
            verdict,
            rule_id: Some(rule.rule_id.clone()),
            rule_revision: Some(rule.rule_revision.clone()),
            reason_code: Some(reason),
            verdicts: Vec::new(),
            judge_config_ref: "judge-ref".into(),
        }
    }
}

/// The judge every class needs beside its own.
pub fn prepared() -> Option<JudgePermission> {
    FakeJudge::new(Says::Allow).permission()
}

/// A policy that allows whatever these rules do not decide.
pub fn allow_but(rules: Value) -> PermissionPolicy {
    PermissionPolicy {
        default: PermissionDecision::Allow,
        rules: from_value(rules).unwrap(),
        ..PermissionPolicy::default()
    }
}

/// Reads the policy as it is each time, so a test may change it.
pub fn loading(policy: &Rc<RefCell<PermissionPolicy>>) -> ReloadPolicy {
    let now = policy.clone();
    Rc::new(move || {
        let loaded = now.borrow().clone();
        Box::pin(async { Ok(loaded) })
    })
}

/// What a session's people were asked, with the judge's advice, and each decision for the run log.
#[derive(Default)]
pub struct Seen {
    asked: RefCell<Vec<(RequestPermissionRequest, Option<JudgedDecision>)>>,
    decisions: RefCell<Vec<PermissionInfo>>,
}

impl Seen {
    /// People who say the same to every ask.
    pub fn people(self: &Rc<Self>, says: Option<&'static str>) -> Option<AskPermission> {
        let seen = self.clone();
        Some(Rc::new(move |request, _, judged| {
            seen.asked.borrow_mut().push((request, judged));
            Box::pin(async move { Ok(says.map(str::to_owned)) })
        }))
    }

    pub fn log(self: &Rc<Self>) -> Option<Rc<dyn Fn(PermissionInfo)>> {
        let seen = self.clone();
        Some(Rc::new(move |info| seen.decisions.borrow_mut().push(info)))
    }

    /// The title of each ask.
    pub fn asked(&self) -> Vec<String> {
        let asked = self.asked.borrow();
        let titles = asked.iter().map(|(request, _)| request.tool_call.title());
        titles.map(|title| title.expect("a title").to_owned()).collect()
    }

    /// What the judge said with each ask.
    pub fn advice(&self) -> Vec<Option<JudgedDecision>> {
        self.asked.borrow().iter().map(|(_, judged)| judged.clone()).collect()
    }

    /// What the judge said with the only ask.
    #[track_caller]
    pub fn only_advice(&self) -> JudgedDecision {
        match &self.advice()[..] {
            [Some(said)] => said.clone(),
            other => panic!("not one ask with advice: {other:?}"),
        }
    }

    pub fn decisions(&self) -> Vec<String> {
        self.infos().into_iter().map(|info| info.decision).collect()
    }

    pub fn infos(&self) -> Vec<PermissionInfo> {
        self.decisions.borrow().clone()
    }
}

/// The turn of a bridge that a test drives without a session.
#[derive(Default)]
pub struct Turn {
    over: Cell<bool>,
    abort: AbortController,
}

impl Turn {
    pub fn end(&self) {
        self.over.set(true);
    }

    pub fn live(self: &Rc<Self>) -> Rc<dyn Fn() -> Option<ClaudeSdkLiveTurn>> {
        let turn = self.clone();
        Rc::new(move || {
            (!turn.over.get()).then(|| ClaudeSdkLiveTurn {
                id: "turn-1".into(),
                signal: turn.abort.signal(),
                step: None,
            })
        })
    }

    /// The options of a bridge in the stand's directory whose session has this turn.
    pub fn bridge(self: &Rc<Self>, s: &Stand) -> ClaudeSdkPermissionBridgeOptions {
        self.bridge_in(s.dir.path())
    }

    pub fn bridge_in(self: &Rc<Self>, cwd: &str) -> ClaudeSdkPermissionBridgeOptions {
        ClaudeSdkPermissionBridgeOptions::new("claude-sdk", "sess_x", cwd, self.live(), silent_logger())
    }
}
