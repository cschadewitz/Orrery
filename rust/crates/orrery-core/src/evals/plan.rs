//! What an experiment will run (#2464): pure, so what a person is shown and what is run are one list.

use indexmap::IndexMap;
use orrery_model::{EvalCase, EvalGrader, EvalSuite, EvalTrialPlan};

pub fn eval_trial_id(case_id: &str, variant_id: &str, repeat: i64) -> String {
    format!("{case_id}.{variant_id}.{repeat}")
}

/// How many trials a suite plans, without planning them.
pub fn eval_trial_count(suite: &EvalSuite) -> i64 {
    let count = |items: usize| i64::try_from(items).unwrap_or(i64::MAX);
    count(suite.cases.len())
        .saturating_mul(count(suite.variants.len()))
        .saturating_mul(suite.repeats)
}

/// Every trial, in the order they start. One repeat of everything comes before the next, so an
/// experiment that is stopped early has compared the variants evenly. Within a case the variants
/// run side by side, and which goes first rotates, so none always meets a fresher provider.
pub fn plan_eval_trials(suite: &EvalSuite) -> Vec<EvalTrialPlan> {
    let mut trials = Vec::new();
    for (round, repeat) in (1..=suite.repeats).enumerate() {
        for (case_index, case) in suite.cases.iter().enumerate() {
            let first = (case_index + round) % suite.variants.len().max(1);
            let (after, before) = suite.variants.split_at(first);
            for variant in before.iter().chain(after) {
                trials.push(EvalTrialPlan {
                    trial_id: eval_trial_id(&case.id, &variant.id, repeat),
                    case_id: case.id.clone(),
                    variant_id: variant.id.clone(),
                    repeat,
                });
            }
        }
    }
    trials
}

/// The graders a case's trials get: the suite's, then its own.
pub fn eval_graders_for<'a>(suite: &'a EvalSuite, case: &'a EvalCase) -> impl Iterator<Item = &'a EvalGrader> + Clone {
    suite.graders.iter().chain(&case.graders)
}

/// The gate answers a case's trials get: its own replace the suite's for the same node.
pub fn eval_answers_for<'a>(suite: &'a EvalSuite, case: &'a EvalCase) -> IndexMap<&'a str, &'a str> {
    let answers = suite.answers.iter().chain(&case.answers);
    answers.map(|(node, option)| (node.as_str(), option.as_str())).collect()
}
