//! A stand-in for the judge (#701), and what the tests of its lanes share.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{AbortSignal, Result};
use orrery_contracts::agents::{
    JudgePermission, PlainRuleJudgeInput, PlainRuleJudgeOutcome, PlainRuleOutcome, PlainRuleReasonCode,
    PlainRuleVerdict,
};
use orrery_guards::judged_lane::{Redact, ReloadPolicy};
use orrery_model::permission::PermissionPolicy;

use crate::common::{Value, json, load};

type Says = Box<dyn Fn(PlainRuleJudgeOutcome) -> Result<PlainRuleJudgeOutcome>>;

/// Answers `covered` for the first rule it is sent, or what `says` makes of that, and keeps what it was asked.
pub struct FakeJudge {
    pub asked: RefCell<Vec<PlainRuleJudgeInput>>,
    says: Says,
}

impl FakeJudge {
    pub fn covering() -> Rc<Self> {
        Self::saying(Ok)
    }

    pub fn saying(says: impl Fn(PlainRuleJudgeOutcome) -> Result<PlainRuleJudgeOutcome> + 'static) -> Rc<Self> {
        Rc::new(FakeJudge {
            asked: RefCell::default(),
            says: Box::new(says),
        })
    }

    /// A verdict that is not `covered`.
    pub fn refusing(verdict: PlainRuleVerdict, reason: PlainRuleReasonCode) -> Rc<Self> {
        Self::saying(move |covered| {
            Ok(PlainRuleJudgeOutcome {
                outcome: PlainRuleOutcome::NoMatch,
                verdict,
                reason_code: Some(reason),
                ..covered
            })
        })
    }

    pub fn judge(self: &Rc<Self>) -> JudgePermission {
        let this = Rc::clone(self);
        Rc::new(move |input, _| {
            let rule = &input.rules[0];
            let covered = PlainRuleJudgeOutcome {
                outcome: PlainRuleOutcome::Allow,
                verdict: PlainRuleVerdict::Covered,
                rule_id: Some(rule.rule_id.clone()),
                rule_revision: Some(rule.rule_revision.clone()),
                reason_code: Some(PlainRuleReasonCode::MatchesCriterion),
                verdicts: vec![],
                judge_config_ref: "judge-ref".into(),
            };
            this.asked.borrow_mut().push(input);
            let answer = (this.says)(covered);
            Box::pin(async move { answer })
        })
    }

    pub fn calls(&self) -> usize {
        self.asked.borrow().len()
    }
}

/// The evaluated policy for an agent whose config has `rules`, with `default: ask`.
pub async fn policy_of(rules: Value) -> PermissionPolicy {
    load("a", json!({ "default": "ask", "rules": rules }), &[]).await
}

/// The policy never changes.
pub fn still(policy: &PermissionPolicy) -> ReloadPolicy {
    let policy = policy.clone();
    Rc::new(move || {
        let policy = policy.clone();
        Box::pin(async move { Ok(policy) })
    })
}

/// No session secrets: every text is sent as it is.
pub fn same() -> Redact {
    Rc::new(str::to_owned)
}

pub fn hiding(secret: &'static str) -> Redact {
    Rc::new(move |text| text.replace(secret, "[redacted]"))
}

pub fn signal() -> AbortSignal {
    AbortSignal::never()
}
