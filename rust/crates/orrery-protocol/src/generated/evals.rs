//! Generated from packages/protocol/src/evals.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

use orrery_model::generated::model_evals::{
    EvalGradeJudge, EvalGradeVerdict, EvalSuiteLimits, EvalTarget, EvalTrialOutcome, EvalTrialStatus, EvalUsage,
};

pub const EVALS_SUITES_LIST_METHOD: &str = "evals.suites.list";

pub const EVALS_EXPERIMENTS_LIST_METHOD: &str = "evals.experiments.list";

pub const EVALS_EXPERIMENTS_GET_METHOD: &str = "evals.experiments.get";

pub const EVALS_TRIALS_LIST_METHOD: &str = "evals.trials.list";

pub const EVALS_READ_METHODS: &[&str] = &[
    "evals.suites.list",
    "evals.experiments.list",
    "evals.experiments.get",
    "evals.trials.list",
];

pub const EVALS_PLAN_METHOD: &str = "evals.plan";

pub const EVALS_START_METHOD: &str = "evals.start";

pub const EVALS_CANCEL_METHOD: &str = "evals.cancel";

pub const EVALS_REGRADE_METHOD: &str = "evals.regrade";

pub const EVALS_WRITE_METHODS: &[&str] = &["evals.plan", "evals.start", "evals.cancel", "evals.regrade"];

/// The most a page of suites or trials encodes to, as UTF-8 JSON. A page always has one row at least.
pub const EVALS_PAGE_MAX_BYTES: i64 = 262_144;

pub const EVALS_SUITES_LIMIT_DEFAULT: i64 = 50;

pub const EVALS_SUITES_LIMIT_MAX: i64 = 100;

pub const EVALS_EXPERIMENTS_LIMIT_DEFAULT: i64 = 20;

pub const EVALS_EXPERIMENTS_LIMIT_MAX: i64 = 50;

pub const EVALS_TRIALS_LIMIT_DEFAULT: i64 = 50;

pub const EVALS_TRIALS_LIMIT_MAX: i64 = 200;

/// Problems, and again warnings, shown for one suite. `omittedProblems` counts the rest.
pub const EVALS_PROBLEMS_MAX: i64 = 50;

/// One thing wrong with a suite: where in the file, and what.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalProblemView {
    pub path: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalSuiteView {
    /// The file's name in `evals/`.
    pub file: String,
    /// What is in the file. Absent when it cannot be read as a suite; `problems` says why.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suite: Option<EvalSuiteViewSuite>,
    /// It cannot run while there is one of these. `evals.plan` checks more than this list does.
    pub problems: Vec<EvalProblemView>,
    pub warnings: Vec<EvalProblemView>,
    pub omitted_problems: i64,
}

impl EvalSuiteView {
    /// The fields without a default. The others have theirs.
    pub fn new(
        file: String,
        problems: Vec<EvalProblemView>,
        warnings: Vec<EvalProblemView>,
        omitted_problems: i64,
    ) -> Self {
        Self {
            file,
            suite: None,
            problems,
            warnings,
            omitted_problems,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalsSuitesListParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalsSuitesListResult {
    /// In file order. A file that is no suite is listed only for a caller who may see every workflow.
    pub suites: Vec<EvalSuiteView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

impl EvalsSuitesListResult {
    /// The fields without a default. The others have theirs.
    pub fn new(suites: Vec<EvalSuiteView>) -> Self {
        Self {
            suites,
            next_cursor: None,
        }
    }
}

/// Where the planned trials went. The counts after `planned` add up to it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalCountsView {
    pub planned: i64,
    pub passed: i64,
    pub failed: i64,
    pub ungraded: i64,
    pub needs_person: i64,
    pub not_run: i64,
    pub unfinished: i64,
}

orrery_schema::string_enum! {
    /// Why this daemon is not running an experiment that has not ended. It looks again by itself every
    /// few seconds, except when it says `stopped`.
    ///
    /// - `starter-credential`: the credential it was started with has ended, or no longer allows it. An
    /// experiment the command line started has none, so this daemon leaves it to the command line.
    /// - `another-process`: another Orrery process is running it, or still has a run of one of its trials.
    /// - `maintenance`: the daemon is taking no new work, because an update is waiting for it.
    /// - `read-only`: this daemon only reads the workspace.
    /// - `stopped`: running it failed, as the daemon's log says, or this daemon was started without
    /// picking up earlier work. It goes on when the person sends `evals.start` again. Also one whose
    /// record does not name the workflows it runs, which can only be read and cancelled.
    pub enum EvalHeldReason {
        StarterCredential = "starter-credential",
        AnotherProcess = "another-process",
        Maintenance = "maintenance",
        ReadOnly = "read-only",
        Stopped = "stopped",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalExperimentSummaryView {
    pub experiment_id: String,
    pub suite_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suite_name: Option<String>,
    pub suite_revision: String,
    pub created_at: String,
    /// The principal who started it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_by: Option<String>,
    pub state: EvalExperimentSummaryViewState,
    /// With `state` `running` only: this daemon is not running it now, and why.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held: Option<EvalHeldReason>,
    /// It was cancelled, and its last trials are being stopped.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cancelling: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    /// Why it ended, when it did not complete.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub counts: EvalCountsView,
    /// Trials being graded again. `failed`: grading stopped with `left` still to do.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub regrading: Option<EvalExperimentSummaryViewRegrading>,
}

impl EvalExperimentSummaryView {
    /// The fields without a default. The others have theirs.
    pub fn new(
        experiment_id: String,
        suite_id: String,
        suite_revision: String,
        created_at: String,
        state: EvalExperimentSummaryViewState,
        counts: EvalCountsView,
    ) -> Self {
        Self {
            experiment_id,
            suite_id,
            suite_name: None,
            suite_revision,
            created_at,
            started_by: None,
            state,
            held: None,
            cancelling: false,
            ended_at: None,
            reason: None,
            counts,
            regrading: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalsExperimentsListParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suite_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalsExperimentsListResult {
    /// Newest first.
    pub experiments: Vec<EvalExperimentSummaryView>,
    /// Experiments among these whose journal is damaged. Nothing of them can be read, so whose they
    /// are is not known, and only a caller who may see everything is told.
    pub unreadable: Vec<String>,
    /// There may be older ones. A page can be short, or empty, and still have this.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

impl EvalsExperimentsListResult {
    /// The fields without a default. The others have theirs.
    pub fn new(experiments: Vec<EvalExperimentSummaryView>, unreadable: Vec<String>) -> Self {
        Self {
            experiments,
            unreadable,
            next_cursor: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EvalCostView {
    pub costs: Vec<CostsItem>,
    pub of: i64,
    pub known: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Interval {
    pub low: f64,
    pub high: f64,
}

/// `evalReport`'s answer (#2469), with each comparison also in words, so every screen says the same.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalReportView {
    pub experiment_id: String,
    pub suite_id: String,
    /// Every planned trial was taken to its end. When false, whatever shows this report says so.
    pub complete: bool,
    pub state: EvalReportViewState,
    pub workspace: EvalReportViewWorkspace,
    pub repeats: i64,
    pub counts: EvalCountsView,
    pub variants: Vec<EvalReportViewVariants>,
    pub comparisons: Vec<EvalReportViewComparisons>,
    pub cases: Vec<EvalReportViewCases>,
    pub judging: EvalCostView,
    /// What agents and judges reported and the journal recorded. Not a bill: a judge's reply lost when
    /// the daemon stopped can have been charged without being here, and is asked for again.
    pub spent: Vec<CostsItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalsExperimentsGetParams {
    pub experiment_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EvalsExperimentsGetResult {
    pub experiment: EvalsExperimentsGetResultExperiment,
    pub report: EvalReportView,
}

orrery_schema::string_enum! {
    pub enum EvalTrialVerdictView {
        Pass = "pass",
        Fail = "fail",
        Ungraded = "ungraded",
        NeedsPerson = "needs-person",
        NotRun = "not-run",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalTrialView {
    pub trial_id: String,
    pub case_id: String,
    pub variant_id: String,
    /// From 1.
    pub repeat: i64,
    /// 0 before it has started.
    pub attempt: i64,
    /// Its latest attempt's run, which is an ordinary run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    /// Absent while it waits or runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<EvalTrialStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<EvalTrialOutcome>,
    /// What it counts as in the report. Absent while it waits or runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verdict: Option<EvalTrialVerdictView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<EvalUsage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// How many times it was graded. `evals.regrade` repeats this.
    pub round: i64,
    /// `reason` is withheld from a caller without `artifacts.read`, since it may quote one.
    pub grades: Vec<EvalTrialViewGrades>,
}

impl EvalTrialView {
    /// The fields without a default. The others have theirs.
    pub fn new(
        trial_id: String,
        case_id: String,
        variant_id: String,
        repeat: i64,
        attempt: i64,
        round: i64,
        grades: Vec<EvalTrialViewGrades>,
    ) -> Self {
        Self {
            trial_id,
            case_id,
            variant_id,
            repeat,
            attempt,
            run_id: None,
            started_at: None,
            finished_at: None,
            status: None,
            outcome: None,
            verdict: None,
            duration_ms: None,
            usage: None,
            reason: None,
            round,
            grades,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalsTrialsListParams {
    pub experiment_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub case_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variant_id: Option<String>,
    /// `unfinished`: those with no verdict yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verdict: Option<EvalsTrialsListParamsVerdict>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

impl EvalsTrialsListParams {
    /// The fields without a default. The others have theirs.
    pub fn new(experiment_id: String) -> Self {
        Self {
            experiment_id,
            case_id: None,
            variant_id: None,
            verdict: None,
            cursor: None,
            limit: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalsTrialsListResult {
    /// In the order they were planned, which never changes.
    pub trials: Vec<EvalTrialView>,
    /// How many match the filters, on every page together.
    pub total: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

impl EvalsTrialsListResult {
    /// The fields without a default. The others have theirs.
    pub fn new(trials: Vec<EvalTrialView>, total: i64) -> Self {
        Self {
            trials,
            total,
            next_cursor: None,
        }
    }
}

/// A model that grades trials, as the configuration has it now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalJudgeView {
    pub grader_id: String,
    /// The case whose own grader it is; absent for one of the suite's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub case_id: Option<String>,
    pub agent_id: String,
    /// Absent: the agent chooses.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The artifacts of each trial it is sent, with its rubric and the case's description, inputs and expected result.
    pub artifacts: Vec<String>,
}

impl EvalJudgeView {
    /// The fields without a default. The others have theirs.
    pub fn new(grader_id: String, agent_id: String, artifacts: Vec<String>) -> Self {
        Self {
            grader_id,
            case_id: None,
            agent_id,
            model: None,
            artifacts,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalsPlanParams {
    pub suite_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalsPlanResult {
    pub experiment_id: String,
    pub suite_id: String,
    pub suite_revision: String,
    pub trials: i64,
    pub plan_revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suite_name: Option<String>,
    pub target: EvalTarget,
    pub cases: i64,
    pub repeats: i64,
    /// In suite order: the first is the baseline.
    pub variants: Vec<EvalsPlanResultVariants>,
    pub workspace: EvalsPlanResultWorkspace,
    pub limits: EvalSuiteLimits,
    /// Whoever starts the experiment allows this sending, so it is shown before they do.
    pub judges: Vec<EvalJudgeView>,
    /// Whether a report could call any variant better or worse. False when even a variant that always
    /// passed could not be told from one that never did: too few trials, or a shared workspace.
    pub can_compare: bool,
    pub warnings: Vec<EvalProblemView>,
}

impl EvalsPlanResult {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        experiment_id: String,
        suite_id: String,
        suite_revision: String,
        trials: i64,
        plan_revision: String,
        target: EvalTarget,
        cases: i64,
        repeats: i64,
        variants: Vec<EvalsPlanResultVariants>,
        workspace: EvalsPlanResultWorkspace,
        limits: EvalSuiteLimits,
        judges: Vec<EvalJudgeView>,
        can_compare: bool,
        warnings: Vec<EvalProblemView>,
    ) -> Self {
        Self {
            experiment_id,
            suite_id,
            suite_revision,
            trials,
            plan_revision,
            suite_name: None,
            target,
            cases,
            repeats,
            variants,
            workspace,
            limits,
            judges,
            can_compare,
            warnings,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalsStartParams {
    pub experiment_id: String,
    pub suite_id: String,
    pub suite_revision: String,
    pub trials: i64,
    pub plan_revision: String,
}

/// The experiment as it is after the call. It goes on in the daemon.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExperimentResult {
    pub experiment: EvalExperimentSummaryView,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalsRegradeParams {
    pub experiment_id: String,
    /// Finished trials of an experiment that has ended, each with the `round` it was read at. If one
    /// was graded since, nothing is graded, so a repeated request never pays its judges twice.
    pub trials: Vec<EvalsRegradeParamsTrials>,
}

/// What is in the file. Absent when it cannot be read as a suite; `problems` says why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalSuiteViewSuite {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The same for a file whose comments or layout changed.
    pub revision: String,
    pub target: EvalTarget,
    pub cases: i64,
    /// In suite order: the first is the baseline.
    pub variants: Vec<String>,
    pub repeats: i64,
    pub trials: i64,
    pub workspace: EvalSuiteViewSuiteWorkspace,
}

impl EvalSuiteViewSuite {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        revision: String,
        target: EvalTarget,
        cases: i64,
        variants: Vec<String>,
        repeats: i64,
        trials: i64,
        workspace: EvalSuiteViewSuiteWorkspace,
    ) -> Self {
        Self {
            id,
            name: None,
            description: None,
            revision,
            target,
            cases,
            variants,
            repeats,
            trials,
            workspace,
        }
    }
}

orrery_schema::string_enum! {
    pub enum EvalSuiteViewSuiteWorkspace {
        Isolated = "isolated",
        Shared = "shared",
    }
}

orrery_schema::string_enum! {
    pub enum EvalExperimentSummaryViewState {
        Running = "running",
        Completed = "completed",
        Cancelled = "cancelled",
        CostLimit = "cost-limit",
        Failed = "failed",
    }
}

/// Trials being graded again. `failed`: grading stopped with `left` still to do.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalExperimentSummaryViewRegrading {
    pub state: EvalExperimentSummaryViewRegradingState,
    pub left: i64,
}

orrery_schema::string_enum! {
    pub enum EvalExperimentSummaryViewRegradingState {
        Running = "running",
        Failed = "failed",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CostsItem {
    pub currency: String,
    pub amount: f64,
}

orrery_schema::string_enum! {
    pub enum EvalReportViewState {
        Running = "running",
        Completed = "completed",
        Cancelled = "cancelled",
        CostLimit = "cost-limit",
        Failed = "failed",
    }
}

orrery_schema::string_enum! {
    pub enum EvalReportViewWorkspace {
        Isolated = "isolated",
        Shared = "shared",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalReportViewVariants {
    pub variant_id: String,
    pub baseline: bool,
    pub complete: bool,
    pub counts: EvalCountsView,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pass_rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pass_rate_interval: Option<Interval>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub median_duration_ms: Option<f64>,
    pub cost: EvalCostView,
}

impl EvalReportViewVariants {
    /// The fields without a default. The others have theirs.
    pub fn new(variant_id: String, baseline: bool, complete: bool, counts: EvalCountsView, cost: EvalCostView) -> Self {
        Self {
            variant_id,
            baseline,
            complete,
            counts,
            pass_rate: None,
            pass_rate_interval: None,
            median_duration_ms: None,
            cost,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalReportViewComparisons {
    pub variant_id: String,
    pub baseline_id: String,
    pub complete: bool,
    pub verdict: EvalReportViewComparisonsVerdict,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_clear: Option<EvalReportViewComparisonsNotClear>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub difference: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval: Option<Interval>,
    pub cases: i64,
    pub better_cases: Vec<String>,
    pub worse_cases: Vec<String>,
    pub not_compared: Vec<String>,
    pub text: String,
}

impl EvalReportViewComparisons {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        variant_id: String,
        baseline_id: String,
        complete: bool,
        verdict: EvalReportViewComparisonsVerdict,
        cases: i64,
        better_cases: Vec<String>,
        worse_cases: Vec<String>,
        not_compared: Vec<String>,
        text: String,
    ) -> Self {
        Self {
            variant_id,
            baseline_id,
            complete,
            verdict,
            not_clear: None,
            difference: None,
            interval: None,
            cases,
            better_cases,
            worse_cases,
            not_compared,
            text,
        }
    }
}

orrery_schema::string_enum! {
    pub enum EvalReportViewComparisonsVerdict {
        Better = "better",
        Worse = "worse",
        NotClear = "not-clear",
    }
}

orrery_schema::string_enum! {
    pub enum EvalReportViewComparisonsNotClear {
        Running = "running",
        Incomplete = "incomplete",
        SharedWorkspace = "shared-workspace",
        NothingToCompare = "nothing-to-compare",
        UndecidedTrials = "undecided-trials",
        WithinChance = "within-chance",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalReportViewCases {
    pub case_id: String,
    pub variants: Vec<EvalReportViewCasesVariants>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalReportViewCasesVariants {
    pub variant_id: String,
    pub counts: EvalCountsView,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalsExperimentsGetResultExperiment {
    pub experiment_id: String,
    pub suite_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suite_name: Option<String>,
    pub suite_revision: String,
    pub created_at: String,
    /// The principal who started it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_by: Option<String>,
    pub state: EvalExperimentSummaryViewState,
    /// With `state` `running` only: this daemon is not running it now, and why.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held: Option<EvalHeldReason>,
    /// It was cancelled, and its last trials are being stopped.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cancelling: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    /// Why it ended, when it did not complete.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub counts: EvalCountsView,
    /// Trials being graded again. `failed`: grading stopped with `left` still to do.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub regrading: Option<EvalExperimentSummaryViewRegrading>,
    pub target: EvalTarget,
    /// What each variant's trials run, pinned when it started. In suite order: the first is the baseline.
    pub variants: Vec<EvalsExperimentsGetResultExperimentVariants>,
    pub limits: EvalSuiteLimits,
}

impl EvalsExperimentsGetResultExperiment {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        experiment_id: String,
        suite_id: String,
        suite_revision: String,
        created_at: String,
        state: EvalExperimentSummaryViewState,
        counts: EvalCountsView,
        target: EvalTarget,
        variants: Vec<EvalsExperimentsGetResultExperimentVariants>,
        limits: EvalSuiteLimits,
    ) -> Self {
        Self {
            experiment_id,
            suite_id,
            suite_name: None,
            suite_revision,
            created_at,
            started_by: None,
            state,
            held: None,
            cancelling: false,
            ended_at: None,
            reason: None,
            counts,
            regrading: None,
            target,
            variants,
            limits,
        }
    }
}

/// What each variant's trials run, pinned when it started. In suite order: the first is the baseline.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalsExperimentsGetResultExperimentVariants {
    pub variant_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub workflow: EvalsExperimentsGetResultExperimentVariantsWorkflow,
}

impl EvalsExperimentsGetResultExperimentVariants {
    /// The fields without a default. The others have theirs.
    pub fn new(variant_id: String, workflow: EvalsExperimentsGetResultExperimentVariantsWorkflow) -> Self {
        Self {
            variant_id,
            description: None,
            workflow,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalsExperimentsGetResultExperimentVariantsWorkflow {
    pub id: String,
    pub version: String,
    pub revision: String,
}

/// `reason` is withheld from a caller without `artifacts.read`, since it may quote one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalTrialViewGrades {
    pub grader_id: String,
    /// `ungraded`: the grader could not tell. It is never read as a pass.
    pub verdict: EvalGradeVerdict,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// For a `judge`: who answered, by which rubric, and what the asking cost. Not part of the trial's own cost.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub judge: Option<EvalGradeJudge>,
    pub required: bool,
}

impl EvalTrialViewGrades {
    /// The fields without a default. The others have theirs.
    pub fn new(grader_id: String, verdict: EvalGradeVerdict, required: bool) -> Self {
        Self {
            grader_id,
            verdict,
            score: None,
            reason: None,
            judge: None,
            required,
        }
    }
}

orrery_schema::string_enum! {
    /// `unfinished`: those with no verdict yet.
    pub enum EvalsTrialsListParamsVerdict {
        Pass = "pass",
        Fail = "fail",
        Ungraded = "ungraded",
        NeedsPerson = "needs-person",
        NotRun = "not-run",
        Unfinished = "unfinished",
    }
}

impl From<EvalTrialVerdictView> for EvalsTrialsListParamsVerdict {
    fn from(value: EvalTrialVerdictView) -> Self {
        match value {
            EvalTrialVerdictView::Pass => Self::Pass,
            EvalTrialVerdictView::Fail => Self::Fail,
            EvalTrialVerdictView::Ungraded => Self::Ungraded,
            EvalTrialVerdictView::NeedsPerson => Self::NeedsPerson,
            EvalTrialVerdictView::NotRun => Self::NotRun,
        }
    }
}

/// In suite order: the first is the baseline.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalsPlanResultVariants {
    pub variant_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub workflow: EvalsPlanResultVariantsWorkflow,
}

impl EvalsPlanResultVariants {
    /// The fields without a default. The others have theirs.
    pub fn new(variant_id: String, workflow: EvalsPlanResultVariantsWorkflow) -> Self {
        Self {
            variant_id,
            description: None,
            workflow,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalsPlanResultVariantsWorkflow {
    pub id: String,
    pub version: String,
    pub revision: String,
}

orrery_schema::string_enum! {
    pub enum EvalsPlanResultWorkspace {
        Isolated = "isolated",
        Shared = "shared",
    }
}

pub type EvalsStartResult = ExperimentResult;

pub type EvalsCancelParams = EvalsExperimentsGetParams;

/// Still `running` with `cancelling` when its trials take a while to stop. One that had ended is as it was.
pub type EvalsCancelResult = ExperimentResult;

/// Finished trials of an experiment that has ended, each with the `round` it was read at. If one
/// was graded since, nothing is graded, so a repeated request never pays its judges twice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalsRegradeParamsTrials {
    pub trial_id: String,
    pub round: i64,
}

pub type EvalsRegradeResult = ExperimentResult;

/// `Count`
pub static COUNT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1718);
/// `Digest`
pub static DIGEST_SCHEMA: Schema = Schema::at(&super::GRAPH, 1719);
/// `Cursor`
pub static CURSOR_SCHEMA: Schema = Schema::at(&super::GRAPH, 1720);
/// `EvalProblemViewSchema`
pub static EVAL_PROBLEM_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1721);
/// `EvalSuiteViewSchema`
pub static EVAL_SUITE_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1727);
/// `EvalsSuitesListParamsSchema`
pub static EVALS_SUITES_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1731);
/// `EvalsSuitesListResultSchema`
pub static EVALS_SUITES_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1733);
/// `EvalCountsViewSchema`
pub static EVAL_COUNTS_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1734);
/// `EvalHeldReasonSchema`
pub static EVAL_HELD_REASON_SCHEMA: Schema = Schema::at(&super::GRAPH, 1735);
/// `EvalExperimentSummaryViewSchema`
pub static EVAL_EXPERIMENT_SUMMARY_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1741);
/// `EvalsExperimentsListParamsSchema`
pub static EVALS_EXPERIMENTS_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1746);
/// `EvalsExperimentsListResultSchema`
pub static EVALS_EXPERIMENTS_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1749);
/// `CostsSchema`
pub static COSTS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1751);
/// `EvalCostViewSchema`
pub static EVAL_COST_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1752);
/// `IntervalSchema`
pub static INTERVAL_SCHEMA: Schema = Schema::at(&super::GRAPH, 1753);
/// `EvalReportViewSchema`
pub static EVAL_REPORT_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1767);
/// `EvalsExperimentsGetParamsSchema`
pub static EVALS_EXPERIMENTS_GET_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1768);
/// `EvalsExperimentsGetResultSchema`
pub static EVALS_EXPERIMENTS_GET_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1773);
/// `EvalTrialVerdictViewSchema`
pub static EVAL_TRIAL_VERDICT_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1774);
/// `EvalTrialViewSchema`
pub static EVAL_TRIAL_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1783);
/// `EvalsTrialsListParamsSchema`
pub static EVALS_TRIALS_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1790);
/// `EvalsTrialsListResultSchema`
pub static EVALS_TRIALS_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1792);
/// `EvalJudgeViewSchema`
pub static EVAL_JUDGE_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1793);
/// `EvalsPlanParamsSchema`
pub static EVALS_PLAN_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1794);
/// `EvalsPlanResultSchema`
pub static EVALS_PLAN_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1797);
/// `EvalsStartParamsSchema`
pub static EVALS_START_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1798);
/// `ExperimentResultSchema`
pub static EXPERIMENT_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1799);
/// `EvalsStartResultSchema`
pub static EVALS_START_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1799);
/// `EvalsCancelParamsSchema`
pub static EVALS_CANCEL_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1800);
/// `EvalsCancelResultSchema`
pub static EVALS_CANCEL_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1799);
/// `EvalsRegradeParamsSchema`
pub static EVALS_REGRADE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1803);
/// `EvalsRegradeResultSchema`
pub static EVALS_REGRADE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1799);
orrery_schema::parsed!(EvalProblemView, EVAL_PROBLEM_VIEW_SCHEMA);
orrery_schema::parsed!(EvalSuiteView, EVAL_SUITE_VIEW_SCHEMA);
orrery_schema::parsed!(EvalsSuitesListParams, EVALS_SUITES_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(EvalsSuitesListResult, EVALS_SUITES_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(EvalCountsView, EVAL_COUNTS_VIEW_SCHEMA);
orrery_schema::parsed!(EvalExperimentSummaryView, EVAL_EXPERIMENT_SUMMARY_VIEW_SCHEMA);
orrery_schema::parsed!(EvalsExperimentsListParams, EVALS_EXPERIMENTS_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(EvalsExperimentsListResult, EVALS_EXPERIMENTS_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(EvalCostView, EVAL_COST_VIEW_SCHEMA);
orrery_schema::parsed!(Interval, INTERVAL_SCHEMA);
orrery_schema::parsed!(EvalReportView, EVAL_REPORT_VIEW_SCHEMA);
orrery_schema::parsed!(EvalsExperimentsGetParams, EVALS_EXPERIMENTS_GET_PARAMS_SCHEMA);
orrery_schema::parsed!(EvalsExperimentsGetResult, EVALS_EXPERIMENTS_GET_RESULT_SCHEMA);
orrery_schema::parsed!(EvalTrialView, EVAL_TRIAL_VIEW_SCHEMA);
orrery_schema::parsed!(EvalsTrialsListParams, EVALS_TRIALS_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(EvalsTrialsListResult, EVALS_TRIALS_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(EvalJudgeView, EVAL_JUDGE_VIEW_SCHEMA);
orrery_schema::parsed!(EvalsPlanParams, EVALS_PLAN_PARAMS_SCHEMA);
orrery_schema::parsed!(EvalsPlanResult, EVALS_PLAN_RESULT_SCHEMA);
orrery_schema::parsed!(EvalsStartParams, EVALS_START_PARAMS_SCHEMA);
orrery_schema::parsed!(ExperimentResult, EXPERIMENT_RESULT_SCHEMA);
orrery_schema::parsed!(EvalsRegradeParams, EVALS_REGRADE_PARAMS_SCHEMA);
