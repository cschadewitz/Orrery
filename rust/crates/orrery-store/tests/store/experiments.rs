//! A two-trial experiment, for the tests of its journal (#2466) and of what a backup holds.

use std::rc::Rc;

use orrery_base::json;
use orrery_core::evals::{EvalEventInput, plan_eval_trials};
use orrery_model::{EvalPins, EvalPinsWorkflows, EvalSuite};
use orrery_schema::Parse as _;
use orrery_store::ReadEnv;

pub const EXPERIMENT: &str = "exp_01JF0000000000000000000000";
pub const TRIALS: [&str; 2] = ["one.baseline.1", "one.baseline.2"];

pub fn evals_on() -> ReadEnv {
    Rc::new(|name| (name == "ORRERY_INCUBATING").then(|| "evals".to_owned()))
}

pub fn suite() -> EvalSuite {
    EvalSuite::parse(&json!({
        "id": "greets",
        "name": "Grüße",
        "target": { "workflow": "hello" },
        "cases": [{ "id": "one", "vars": { "to": "Zoë" } }],
        "repeats": 2,
        "graders": [{ "id": "done", "type": "outcome" }],
    }))
    .unwrap()
}

pub fn created() -> EvalEventInput {
    let digest = format!("sha256:{}", "a".repeat(64));
    let suite = suite();
    let workflow = EvalPinsWorkflows {
        id: "hello".to_owned(),
        version: "1".to_owned(),
        revision: digest.clone(),
    };
    EvalEventInput::ExperimentCreated {
        actor: None,
        pins: EvalPins::new(digest, [("baseline".to_owned(), workflow)].into_iter().collect()),
        trials: plan_eval_trials(&suite),
        suite,
    }
}

pub fn started(trial_id: &str, run_id: &str) -> EvalEventInput {
    EvalEventInput::TrialStarted {
        trial_id: trial_id.to_owned(),
        attempt: 1,
        run_id: run_id.to_owned(),
    }
}

pub fn finished(trial_id: &str) -> EvalEventInput {
    EvalEventInput::TrialFinished {
        trial_id: trial_id.to_owned(),
        attempt: 1,
        status: orrery_model::EvalTrialStatus::Finished,
        outcome: Some(orrery_model::EvalTrialOutcome::Success),
        duration_ms: None,
        usage: Some(orrery_model::EvalUsage {
            turns: Some(2),
            costs: vec![orrery_model::evals::Cost {
                currency: "USD".to_owned(),
                amount: 0.25,
            }],
            cost_complete: true,
        }),
        reason: None,
    }
}

pub fn graded(trial_id: &str, round: i64) -> EvalEventInput {
    EvalEventInput::TrialGraded {
        trial_id: trial_id.to_owned(),
        attempt: 1,
        round,
        grades: vec![orrery_model::EvalGrade::new(
            "done".to_owned(),
            orrery_model::EvalGradeVerdict::Pass,
            "the run succeeded".to_owned(),
        )],
    }
}
