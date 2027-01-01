//! What the `evals.*` methods answer (#2474), made from core's suites, states and report.

use std::collections::HashMap;

use indexmap::IndexMap;
use orrery_base::{Json, OrreryError, Result, json, node_path};
use orrery_core::evals::{
    CasePair, EvalCounts, EvalSuiteFile, describe_eval_comparison, eval_graders_for, eval_report, eval_suite_revision,
    eval_trial_count, eval_trial_verdict, pass_rate_difference_interval,
};
use orrery_js::json::{from_value, to_value};
use orrery_model::evals::{EvalTrialState, EvalTrialVerdict, ExperimentState};
use orrery_model::workflow::{ValidationIssue, ValidationResult};
use orrery_model::{EvalPinsWorkflows, EvalSuite, EvalSuiteWorkspace};
use orrery_protocol::evals::{
    EVALS_PROBLEMS_MAX, EvalExperimentSummaryView, EvalExperimentSummaryViewRegrading, EvalExperimentSummaryViewState,
    EvalHeldReason, EvalProblemView, EvalReportView, EvalSuiteView, EvalSuiteViewSuite, EvalTrialView,
};
use serde::de::DeserializeOwned;

use crate::faults::{merged, recast};

pub(super) fn problems(issues: &[ValidationIssue]) -> Vec<EvalProblemView> {
    let shown = issues.iter().take(EVALS_PROBLEMS_MAX as usize);
    let shown = shown.map(|issue| EvalProblemView {
        path: issue.path.clone(),
        message: issue.message.clone(),
    });
    shown.collect()
}

pub(super) fn omitted(issues: &[ValidationIssue]) -> i64 {
    (issues.len() as i64 - EVALS_PROBLEMS_MAX).max(0)
}

pub(super) fn suite_view(
    found: &EvalSuiteFile,
    check: impl FnOnce(&EvalSuite) -> Result<ValidationResult>,
) -> Result<EvalSuiteView> {
    let file = node_path::basename(&found.file).to_owned();
    let suite = match &found.suite {
        Ok(suite) => suite,
        Err(error) => {
            let text = |issue: &Json, field| issue.get(field).and_then(Json::as_str).unwrap_or_default().to_owned();
            let errors: Vec<ValidationIssue> = match error.detail("issues").and_then(Json::as_array) {
                Some(issues) => issues
                    .iter()
                    .map(|issue| ValidationIssue::new(text(issue, "path"), text(issue, "message")))
                    .collect(),
                None => vec![ValidationIssue::new("", error.message())],
            };
            return Ok(EvalSuiteView::new(
                file,
                problems(&errors),
                Vec::new(),
                omitted(&errors),
            ));
        }
    };
    let ValidationResult { errors, warnings, .. } = check(suite)?;
    let shown = EvalSuiteViewSuite {
        id: suite.id.clone(),
        name: suite.name.clone(),
        description: suite.description.clone(),
        revision: eval_suite_revision(suite),
        target: suite.target.clone(),
        cases: suite.cases.len() as i64,
        variants: suite.variants.iter().map(|variant| variant.id.clone()).collect(),
        repeats: suite.repeats,
        trials: eval_trial_count(suite),
        workspace: recast(&suite.workspace)?,
    };
    let omitted = omitted(&errors) + omitted(&warnings);
    let view = EvalSuiteView::new(file, problems(&errors), problems(&warnings), omitted);
    Ok(EvalSuiteView {
        suite: Some(shown),
        ..view
    })
}

/// What each trial of an experiment counts as.
pub(super) fn verdicts_of(state: &ExperimentState) -> impl Fn(&EvalTrialState) -> Option<EvalTrialVerdict> {
    let suite = &state.suite;
    let graders: HashMap<&str, _> = suite
        .cases
        .iter()
        .map(|case| (case.id.as_str(), eval_graders_for(suite, case)))
        .collect();
    move |trial| {
        let graders = graders.get(trial.plan.case_id.as_str()).cloned();
        eval_trial_verdict(trial, graders.into_iter().flatten(), &trial.grades)
    }
}

/// The report's own counts, without the intervals a list has no use for.
fn counts_of(state: &ExperimentState) -> EvalCounts {
    let verdict_of = verdicts_of(state);
    let mut counts = EvalCounts::default();
    for trial in &state.trials {
        counts.count(verdict_of(trial));
    }
    counts
}

/// What the daemon knows of an experiment besides its journal.
#[derive(Default)]
pub(super) struct ExperimentActivity {
    pub held: Option<EvalHeldReason>,
    pub cancelling: bool,
    pub regrading: Option<EvalExperimentSummaryViewRegrading>,
}

pub(super) fn summary_view(
    state: &ExperimentState,
    started_by: Option<String>,
    activity: ExperimentActivity,
) -> Result<EvalExperimentSummaryView> {
    let ExperimentState { suite, ended, .. } = state;
    let shown = match ended {
        Some(ended) => recast(&ended.outcome)?,
        None => EvalExperimentSummaryViewState::Running,
    };
    Ok(EvalExperimentSummaryView {
        suite_name: suite.name.clone(),
        started_by,
        held: activity.held.filter(|_| ended.is_none()),
        cancelling: activity.cancelling && ended.is_none(),
        ended_at: ended.as_ref().map(|ended| ended.at.clone()),
        reason: ended.as_ref().and_then(|ended| ended.reason.clone()),
        regrading: activity.regrading,
        ..EvalExperimentSummaryView::new(
            state.experiment_id.clone(),
            suite.id.clone(),
            state.pins.suite_revision.clone(),
            state.created_at.clone(),
            shown,
            recast(&counts_of(state))?,
        )
    })
}

/// Each variant and the workflow pinned for it, in suite order. `V` is the type the answer has for one.
pub(super) fn variant_views<V: DeserializeOwned>(
    suite: &EvalSuite,
    workflows: &IndexMap<String, EvalPinsWorkflows>,
) -> Result<Vec<V>> {
    let pinned = suite.variants.iter().filter_map(|variant| {
        let workflow = workflows.get(&variant.id)?;
        let mut view = json!({ "variantId": variant.id });
        if let Some(description) = &variant.description {
            view["description"] = json!(description);
        }
        view["workflow"] = to_value(workflow);
        Some(recast(&view))
    });
    pinned.collect()
}

pub(super) fn report_view(state: &ExperimentState) -> Result<EvalReportView> {
    let report = eval_report(state)?;
    let mut view = to_value(&report);
    let comparisons = report.comparisons.iter().map(|comparison| {
        let text = json!({ "text": describe_eval_comparison(comparison) });
        merged(to_value(comparison), text.as_object())
    });
    view["comparisons"] = comparisons.collect();
    recast(&view)
}

/// `reasons`: whether the caller may read artifacts, which a grade's reason may quote.
pub(super) fn trial_view(
    state: &ExperimentState,
    trial: &EvalTrialState,
    verdict: Option<EvalTrialVerdict>,
    reasons: bool,
) -> Result<EvalTrialView> {
    let case = state.suite.cases.iter().find(|case| case.id == trial.plan.case_id);
    let graders = case.into_iter().flat_map(|case| eval_graders_for(&state.suite, case));
    let required: HashMap<&str, bool> = graders.map(|grader| (grader.id(), grader.required())).collect();
    let grades = trial.grades.iter().map(|grade| {
        let mut view = to_value(grade);
        if let (Some(view), false) = (view.as_object_mut(), reasons) {
            view.shift_remove("reason");
        }
        view["required"] = json!(required.get(grade.grader_id.as_str()).copied().unwrap_or(false));
        view
    });
    let mut view = merged(to_value(&trial.plan), to_value(trial).as_object());
    if let Some(verdict) = verdict {
        view["verdict"] = to_value(&verdict);
    }
    view["grades"] = grades.collect();
    if let Some(view) = view.as_object_mut() {
        view.shift_remove("plan");
    }
    from_value(view).map_err(OrreryError::foreign)
}

/// Whether the clearest result there could be, one variant always passing and one never, would be told apart.
pub(super) fn can_compare(suite: &EvalSuite) -> Result<bool> {
    if suite.workspace == EvalSuiteWorkspace::Shared || suite.variants.len() < 2 {
        return Ok(false);
    }
    let repeats = u32::try_from(suite.repeats).unwrap_or(u32::MAX);
    let clearest = CasePair {
        passes: repeats,
        trials: repeats,
        base_passes: 0,
        base_trials: repeats,
    };
    let clearest = vec![clearest; suite.cases.len()];
    Ok(pass_rate_difference_interval(&clearest, suite.variants.len() - 1)?.low > 0.0)
}
