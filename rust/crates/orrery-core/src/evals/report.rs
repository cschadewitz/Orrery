//! What an experiment found (#2469): pure, so the CLI, the daemon and the app show one answer.
//!
//! The report has to be able to say that it cannot tell. Pass rates and differences come with an
//! interval, and a verdict other than `not-clear` needs the whole interval on one side of zero. Every
//! planned trial is in exactly one count, so nothing leaves the total unseen.
//!
//! An interval says what other runs of the same trials would show. That holds only when every planned
//! trial was taken to its end, since what stops an experiment early can depend on how it was going, and
//! only when trials could not see each other. Otherwise the report is of what was seen: counts, rates
//! and differences, with no interval and no verdict.

use indexmap::IndexMap;
use orrery_base::{OrreryError, Result};
use orrery_js::{number, string};
use orrery_model::evals::{Cost, EvalTrialState, EvalTrialVerdict, ExperimentState};
use orrery_model::{EvalEventExperimentEndedOutcome, EvalSuiteWorkspace, EvalTrialStatus, EvalUsage};
use serde::{Deserialize, Serialize};

use super::plan::eval_graders_for;
use super::statistics::{CasePair, Interval, pass_rate_difference, pass_rate_difference_interval, pass_rate_interval};
use super::verdict::eval_trial_verdict;

/// Where the planned trials went. The counts below `planned` add up to it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalCounts {
    pub planned: u32,
    pub passed: u32,
    pub failed: u32,
    pub ungraded: u32,
    pub needs_person: u32,
    pub not_run: u32,
    /// No result yet, or never: waiting, running, or not reached before the experiment stopped.
    pub unfinished: u32,
}

impl EvalCounts {
    /// One more trial, and what it counts as.
    pub fn count(&mut self, verdict: Option<EvalTrialVerdict>) {
        self.planned += 1;
        *match verdict {
            Some(EvalTrialVerdict::Pass) => &mut self.passed,
            Some(EvalTrialVerdict::Fail) => &mut self.failed,
            Some(EvalTrialVerdict::Ungraded) => &mut self.ungraded,
            Some(EvalTrialVerdict::NeedsPerson) => &mut self.needs_person,
            Some(EvalTrialVerdict::NotRun) => &mut self.not_run,
            None => &mut self.unfinished,
        } += 1;
    }

    fn sum(all: impl Iterator<Item = EvalCounts>) -> Self {
        all.fold(EvalCounts::default(), |sum, counts| EvalCounts {
            planned: sum.planned + counts.planned,
            passed: sum.passed + counts.passed,
            failed: sum.failed + counts.failed,
            ungraded: sum.ungraded + counts.ungraded,
            needs_person: sum.needs_person + counts.needs_person,
            not_run: sum.not_run + counts.not_run,
            unfinished: sum.unfinished + counts.unfinished,
        })
    }

    fn decided(&self) -> u32 {
        self.passed + self.failed
    }

    /// Trials with no pass or fail. Why does not matter: which ones they are may still favour a variant.
    fn undecided(&self) -> u32 {
        self.planned - self.decided()
    }
}

/// What agents reported spending. Estimates; the provider's bill is what counts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EvalCost {
    /// Totals by currency, in currency order. Empty when nothing was reported, which is not zero.
    pub costs: Vec<Cost>,
    /// How many trials (or judge answers) spent something.
    pub of: usize,
    /// How many of those are known to be in `costs` in full. Below `of`, the totals are a lower bound.
    pub known: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalVariantReport {
    pub variant_id: String,
    pub baseline: bool,
    /// As the report's own.
    pub complete: bool,
    pub counts: EvalCounts,
    /// Passes over passes and fails. Absent when no trial was either.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pass_rate: Option<f64>,
    /// 95%. Wide enough for every trial without a pass or fail to have gone either way. Absent when the
    /// experiment is incomplete or its workspace is shared.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pass_rate_interval: Option<Interval>,
    /// Of the trials that ran to their end or their time limit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub median_duration_ms: Option<f64>,
    pub cost: EvalCost,
}

orrery_schema::string_enum! {
    pub enum EvalComparisonVerdict {
        Better = "better",
        Worse = "worse",
        NotClear = "not-clear",
    }
}

orrery_schema::string_enum! {
    /// Why a comparison is not clear.
    ///
    /// - `running`: the experiment has not ended. Looking again and again would find a difference sooner
    ///   or later.
    /// - `incomplete`: it stopped before every trial was taken to its end, so the trials seen may be the
    ///   easy ones.
    /// - `shared-workspace`: its trials may have seen what earlier ones left there, so they are not
    ///   separate evidence.
    /// - `nothing-to-compare`: no case has a pass or fail from both.
    /// - `undecided-trials`: there is a difference, unless the trials without a pass or fail hide the
    ///   opposite.
    /// - `within-chance`: identical variants could well have come out like this.
    pub enum EvalNotClearReason {
        Running = "running",
        Incomplete = "incomplete",
        SharedWorkspace = "shared-workspace",
        NothingToCompare = "nothing-to-compare",
        UndecidedTrials = "undecided-trials",
        WithinChance = "within-chance",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalComparison {
    pub variant_id: String,
    pub baseline_id: String,
    /// As the report's own.
    pub complete: bool,
    pub verdict: EvalComparisonVerdict,
    /// Present exactly when the verdict is `not-clear`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_clear: Option<EvalNotClearReason>,
    /// Pass rate minus the baseline's, from -1 to 1, over `cases`. It is compared inside each case, so
    /// in an incomplete experiment it can differ from subtracting the two pass rates.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub difference: Option<f64>,
    /// 95% for all the report's comparisons together, about these cases. As wide, and absent, as a rate's is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval: Option<Interval>,
    /// Cases with a pass or fail from both.
    pub cases: usize,
    /// Case ids, in suite order. One case has few trials: read these as where to look, not as findings.
    pub better_cases: Vec<String>,
    pub worse_cases: Vec<String>,
    /// Cases left out of `difference`, because one of the two has no pass or fail there.
    pub not_compared: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalCaseReport {
    pub case_id: String,
    /// In suite order.
    pub variants: Vec<EvalCaseVariant>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalCaseVariant {
    pub variant_id: String,
    pub counts: EvalCounts,
}

orrery_schema::string_enum! {
    /// `running` until it ends.
    pub enum EvalReportState {
        Running = "running",
        Completed = "completed",
        Cancelled = "cancelled",
        CostLimit = "cost-limit",
        Failed = "failed",
    }
}

impl From<EvalEventExperimentEndedOutcome> for EvalReportState {
    fn from(outcome: EvalEventExperimentEndedOutcome) -> Self {
        match outcome {
            EvalEventExperimentEndedOutcome::Completed => EvalReportState::Completed,
            EvalEventExperimentEndedOutcome::Cancelled => EvalReportState::Cancelled,
            EvalEventExperimentEndedOutcome::CostLimit => EvalReportState::CostLimit,
            EvalEventExperimentEndedOutcome::Failed => EvalReportState::Failed,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalReport {
    pub experiment_id: String,
    pub suite_id: String,
    /// Every planned trial was taken to its end. When false, anything that shows this report says so.
    pub complete: bool,
    pub state: EvalReportState,
    /// Trials in a `shared` workspace may have seen what earlier ones left there, so no variant is called better.
    pub workspace: EvalSuiteWorkspace,
    pub repeats: i64,
    pub counts: EvalCounts,
    /// In suite order, the baseline first.
    pub variants: Vec<EvalVariantReport>,
    /// One for each variant but the baseline.
    pub comparisons: Vec<EvalComparison>,
    pub cases: Vec<EvalCaseReport>,
    /// What model judges spent on the grades that count, which is in no variant's cost.
    pub judging: EvalCost,
    /// Everything reported, by currency: also tries and rounds of grading that were since replaced.
    pub spent: Vec<Cost>,
}

fn median(mut values: Vec<i64>) -> Option<f64> {
    values.sort_unstable();
    let middle = values.len() / 2;
    let upper = *values.get(middle)? as f64;
    Some(if values.len() % 2 == 1 {
        upper
    } else {
        f64::midpoint(values[middle - 1] as f64, upper)
    })
}

fn in_order(mut costs: Vec<Cost>) -> Vec<Cost> {
    costs.sort_by(|a, b| string::compare(&a.currency, &b.currency));
    costs
}

/// What was reported each time something was spent, and whether that can be all of it.
fn add_costs<'a>(spent: impl Iterator<Item = (Option<&'a EvalUsage>, bool)>) -> EvalCost {
    let mut totals: IndexMap<&str, f64> = IndexMap::new();
    let (mut of, mut known) = (0, 0);
    for (usage, whole) in spent {
        of += 1;
        known += usize::from(whole && usage.is_some_and(|usage| usage.cost_complete));
        for Cost { currency, amount } in usage.iter().flat_map(|usage| &usage.costs) {
            *totals.entry(currency).or_default() += amount;
        }
    }
    let costs = totals.into_iter().map(|(currency, amount)| Cost {
        currency: currency.to_owned(),
        amount,
    });
    EvalCost {
        costs: in_order(costs.collect()),
        of,
        known,
    }
}

/// The state keeps the last attempt's usage only, so what an earlier attempt spent is not known.
fn trial_costs(trials: &[&EvalTrialState]) -> EvalCost {
    let started = trials.iter().filter(|trial| trial.attempt > 0);
    add_costs(started.map(|trial| (trial.usage.as_ref(), trial.attempt == 1)))
}

/// Likewise the last round of grades only.
fn judge_costs(trials: &[EvalTrialState]) -> EvalCost {
    add_costs(trials.iter().flat_map(|trial| {
        let whole = trial.round == 1 && trial.attempt == 1;
        let judges = trial.grades.iter().filter_map(|grade| grade.judge.as_ref());
        judges.map(move |judge| (judge.usage.as_ref(), whole))
    }))
}

fn variant_report(
    variant_id: &str,
    baseline: bool,
    complete: bool,
    inferable: bool,
    counts: EvalCounts,
    trials: &[&EvalTrialState],
) -> EvalVariantReport {
    let n = counts.decided();
    let open = counts.undecided();
    let ran = trials.iter().filter(|trial| {
        matches!(
            trial.status,
            Some(EvalTrialStatus::Finished | EvalTrialStatus::TimedOut)
        )
    });
    // More trials narrow an interval, so the plain one is kept in as well.
    let interval = || {
        around([
            pass_rate_interval(counts.passed, n),
            pass_rate_interval(counts.passed, n + open),
            pass_rate_interval(counts.passed + open, n + open),
        ])
    };
    EvalVariantReport {
        variant_id: variant_id.to_owned(),
        baseline,
        complete,
        counts,
        pass_rate: (n > 0).then(|| f64::from(counts.passed) / f64::from(n)),
        pass_rate_interval: inferable.then(interval),
        median_duration_ms: median(ran.filter_map(|trial| trial.duration_ms).collect()),
        cost: trial_costs(trials),
    }
}

/// The narrowest interval that holds all three.
fn around(all: [Interval; 3]) -> Interval {
    all.into_iter().fold(all[0], |a, b| Interval {
        low: a.low.min(b.low),
        high: a.high.max(b.high),
    })
}

/// A case, and where the variant's and the baseline's trials of it went.
type Compared<'a> = (&'a str, EvalCounts, EvalCounts);

/// Passes and trials of both, for the cases in which both have some.
fn pairs(cases: &[Compared<'_>], count: impl Fn(&EvalCounts, &EvalCounts) -> CasePair) -> Vec<CasePair> {
    let pairs = cases.iter().map(|(_, own, base)| count(own, base));
    pairs.filter(|pair| pair.trials > 0 && pair.base_trials > 0).collect()
}

fn compare(
    variant_id: &str,
    baseline_id: &str,
    cases: &[Compared<'_>],
    comparisons: usize,
    complete: bool,
    // Why this experiment can say nothing beyond what was seen, when it cannot.
    only_seen: Option<EvalNotClearReason>,
) -> Result<EvalComparison> {
    let mut better_cases = Vec::new();
    let mut worse_cases = Vec::new();
    let mut not_compared = Vec::new();
    for (case_id, own, base) in cases {
        if own.decided() == 0 || base.decided() == 0 {
            not_compared.push((*case_id).to_owned());
            continue;
        }
        // Whole numbers, so equal rates are equal.
        let ours = u64::from(own.passed) * u64::from(base.decided());
        let theirs = u64::from(base.passed) * u64::from(own.decided());
        if ours > theirs {
            better_cases.push((*case_id).to_owned());
        } else if ours < theirs {
            worse_cases.push((*case_id).to_owned());
        }
    }

    let decided = pairs(cases, |own, base| CasePair {
        passes: own.passed,
        trials: own.decided(),
        base_passes: base.passed,
        base_trials: base.decided(),
    });
    // The undecided trials all going against the variant, and all going for it.
    let against = pairs(cases, |own, base| CasePair {
        passes: own.passed,
        trials: own.planned,
        base_passes: base.passed + base.undecided(),
        base_trials: base.planned,
    });
    let in_favour = pairs(cases, |own, base| CasePair {
        passes: own.passed + own.undecided(),
        trials: own.planned,
        base_passes: base.passed,
        base_trials: base.planned,
    });
    let plain = pass_rate_difference_interval(&decided, comparisons)?;
    let interval = around([
        plain,
        pass_rate_difference_interval(&against, comparisons)?,
        pass_rate_difference_interval(&in_favour, comparisons)?,
    ]);
    let difference = pass_rate_difference(&decided);
    let clear = |interval: Interval| interval.low > 0.0 || interval.high < 0.0;

    let not_clear = if difference.is_none() {
        Some(EvalNotClearReason::NothingToCompare)
    } else if only_seen.is_some() {
        only_seen
    } else if clear(interval) {
        None
    } else if clear(plain) {
        Some(EvalNotClearReason::UndecidedTrials)
    } else {
        Some(EvalNotClearReason::WithinChance)
    };
    Ok(EvalComparison {
        variant_id: variant_id.to_owned(),
        baseline_id: baseline_id.to_owned(),
        complete,
        verdict: if not_clear.is_some() {
            EvalComparisonVerdict::NotClear
        } else if interval.low > 0.0 {
            EvalComparisonVerdict::Better
        } else {
            EvalComparisonVerdict::Worse
        },
        not_clear,
        difference,
        interval: only_seen.is_none().then_some(interval),
        cases: decided.len(),
        better_cases,
        worse_cases,
        not_compared,
    })
}

/// The report of an experiment as its journal stands, whether it ended, was stopped or is still running.
/// Fails for a journal of another suite only, which the fold refuses.
pub fn eval_report(experiment: &ExperimentState) -> Result<EvalReport> {
    let ExperimentState { suite, trials, .. } = experiment;
    let cases: IndexMap<&str, _> = suite.cases.iter().map(|case| (case.id.as_str(), case)).collect();
    let variant_ids: Vec<&str> = suite.variants.iter().map(|variant| variant.id.as_str()).collect();
    let baseline_id = variant_ids.first().copied().unwrap_or_default();

    // Every cell of case x variant exists, so a count is never missing, only zero.
    let mut cells: IndexMap<(&str, &str), EvalCounts> = IndexMap::new();
    for case in &suite.cases {
        cells.extend(
            variant_ids
                .iter()
                .map(|id| ((case.id.as_str(), *id), EvalCounts::default())),
        );
    }
    for trial in trials {
        let plan = &trial.plan;
        let at = (plan.case_id.as_str(), plan.variant_id.as_str());
        let (Some(counts), Some(case)) = (cells.get_mut(&at), cases.get(at.0)) else {
            let message = format!("trial {} is of no case or variant in the suite", plan.trial_id);
            return Err(OrreryError::plain(message));
        };
        counts.count(eval_trial_verdict(trial, eval_graders_for(suite, case), &trial.grades));
    }

    let of_variant = |id| EvalCounts::sum(suite.cases.iter().map(|case| cells[&(case.id.as_str(), id)]));
    let counts = EvalCounts::sum(variant_ids.iter().map(|id| of_variant(*id)));
    let state = (experiment.ended.as_ref()).map_or(EvalReportState::Running, |ended| ended.outcome.into());
    let complete = state == EvalReportState::Completed && counts.unfinished == 0;
    let only_seen = if state == EvalReportState::Running {
        Some(EvalNotClearReason::Running)
    } else if !complete {
        Some(EvalNotClearReason::Incomplete)
    } else if suite.workspace == EvalSuiteWorkspace::Shared {
        Some(EvalNotClearReason::SharedWorkspace)
    } else {
        None
    };

    let variants = variant_ids.iter().map(|id| {
        let own: Vec<&EvalTrialState> = trials.iter().filter(|trial| trial.plan.variant_id == *id).collect();
        let inferable = only_seen.is_none();
        variant_report(id, *id == baseline_id, complete, inferable, of_variant(*id), &own)
    });
    let comparisons = variant_ids.iter().skip(1).map(|id| {
        let cases = suite.cases.iter().map(|case| case.id.as_str());
        let compared: Vec<Compared<'_>> = cases
            .map(|case| (case, cells[&(case, *id)], cells[&(case, baseline_id)]))
            .collect();
        compare(id, baseline_id, &compared, variant_ids.len() - 1, complete, only_seen)
    });
    let cases = suite.cases.iter().map(|case| EvalCaseReport {
        case_id: case.id.clone(),
        variants: variant_ids
            .iter()
            .map(|id| EvalCaseVariant {
                variant_id: (*id).to_owned(),
                counts: cells[&(case.id.as_str(), *id)],
            })
            .collect(),
    });
    Ok(EvalReport {
        experiment_id: experiment.experiment_id.clone(),
        suite_id: suite.id.clone(),
        complete,
        state,
        workspace: suite.workspace,
        repeats: suite.repeats,
        counts,
        variants: variants.collect(),
        comparisons: comparisons.collect::<Result<_>>()?,
        cases: cases.collect(),
        judging: judge_costs(trials),
        spent: in_order(experiment.spent.clone()),
    })
}

fn points(difference: f64) -> String {
    let rounded = number::round(difference * 100.0) as i64;
    let sign = if rounded > 0 { "+" } else { "" };
    format!("{sign}{rounded}")
}

/// A comparison in words, the same ones wherever it is shown. It leads with being incomplete when it is.
pub fn describe_eval_comparison(c: &EvalComparison) -> String {
    let size = c.difference.map_or_else(String::new, |difference| {
        let what = if c.interval.is_some() {
            "Difference"
        } else {
            "Difference seen in these trials only:"
        };
        let interval = c.interval.map_or_else(String::new, |interval| {
            let (low, high) = (points(interval.low), points(interval.high));
            format!(", 95% interval {low} to {high}")
        });
        let cases = if c.cases == 1 { "case" } else { "cases" };
        format!(
            " {what} {} points{interval}, over {} {cases}.",
            points(difference),
            c.cases
        )
    });
    let (variant, baseline) = (&c.variant_id, &c.baseline_id);
    let answer = match c.verdict {
        EvalComparisonVerdict::Better => format!("{variant} is better than {baseline} on these cases."),
        EvalComparisonVerdict::Worse => format!("{variant} is worse than {baseline} on these cases."),
        EvalComparisonVerdict::NotClear => {
            let why = match c.not_clear.unwrap_or(EvalNotClearReason::WithinChance) {
                EvalNotClearReason::Running => "the experiment is still running.",
                EvalNotClearReason::Incomplete => {
                    "the experiment stopped early, and the trials it reached may be the easy ones."
                }
                EvalNotClearReason::SharedWorkspace => {
                    "its trials shared a workspace, so one may have affected the next."
                }
                EvalNotClearReason::NothingToCompare => "no case has a pass or fail from both.",
                EvalNotClearReason::UndecidedTrials => "too many trials gave no pass or fail.",
                EvalNotClearReason::WithinChance => "a difference like this could be chance.",
            };
            format!("Not clear whether {variant} is better or worse than {baseline}: {why}")
        }
    };
    let incomplete = if c.complete { "" } else { "Incomplete experiment. " };
    format!("{incomplete}{answer}{size}")
}
