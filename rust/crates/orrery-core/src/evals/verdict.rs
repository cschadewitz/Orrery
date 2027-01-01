//! What one trial counts as (#2464): the one rule the runner, the report and every screen share.

use orrery_model::evals::{EvalTrialState, EvalTrialVerdict};
use orrery_model::{EvalGrade, EvalGradeVerdict, EvalGrader, EvalTrialOutcome, EvalTrialStatus};

/// A finished trial fails when any required grader fails, whatever the others could not tell. It
/// passes only when every required grader passed: one that is `ungraded`, or has no grade at all,
/// leaves the trial `ungraded`. So does having no required grader, since nothing then said it passed.
///
/// A run that did not end in `success` fails the trial too, whatever the grades say, unless a required
/// `outcome` grader is there: then the suite has said what it expected, and that grade decides.
///
/// No status is a trial still waiting or running, which has no verdict.
pub fn eval_trial_verdict<'a>(
    trial: &EvalTrialState,
    graders: impl IntoIterator<Item = &'a EvalGrader>,
    grades: &[EvalGrade],
) -> Option<EvalTrialVerdict> {
    Some(match trial.status? {
        EvalTrialStatus::TimedOut => EvalTrialVerdict::Fail,
        EvalTrialStatus::NeedsPerson => EvalTrialVerdict::NeedsPerson,
        EvalTrialStatus::NotRun | EvalTrialStatus::Cancelled | EvalTrialStatus::Unknown => EvalTrialVerdict::NotRun,
        EvalTrialStatus::Finished => {
            let required: Vec<&EvalGrader> = graders.into_iter().filter(|grader| grader.required()).collect();
            let expected = required.iter().any(|grader| matches!(grader, EvalGrader::Outcome(_)));
            if !expected && trial.outcome != Some(EvalTrialOutcome::Success) {
                return Some(EvalTrialVerdict::Fail);
            }
            // Of two grades by one grader the later counts.
            let given = |grader: &&EvalGrader| {
                let mut of = grades.iter().rev().filter(|grade| grade.grader_id == grader.id());
                of.next().map(|grade| grade.verdict)
            };
            let verdicts: Vec<Option<EvalGradeVerdict>> = required.iter().map(given).collect();
            if verdicts.contains(&Some(EvalGradeVerdict::Fail)) {
                EvalTrialVerdict::Fail
            } else if !verdicts.is_empty() && verdicts.iter().all(|verdict| *verdict == Some(EvalGradeVerdict::Pass)) {
                EvalTrialVerdict::Pass
            } else {
                EvalTrialVerdict::Ungraded
            }
        }
    })
}
