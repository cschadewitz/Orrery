//! Evals (incubating flag `evals`; docs/adr/0017-evals.md): suites, the trials they plan, their grades,
//! an experiment's journal and its report. The types are in `orrery_model`.
//!
//! From packages/core/src/evals.

pub mod artifacts;
pub mod from_run;
pub mod grade;
pub mod judge;
mod line;
pub mod load;
pub mod pattern;
pub mod plan;
pub mod prompt;
pub mod reduce;
pub mod report;
pub mod statistics;
pub mod validate;
pub mod verdict;

pub use artifacts::{EvalNamed, find_eval_artifact, newest_eval_artifacts};
pub use from_run::{EvalCaseFromRun, EvalCaseMissingInput, EvalCaseSuite, eval_case_from_run};
pub use grade::{EvalArtifact, EvalCheckOptions, GradableTrial, grade_with_built_in_checks};
pub use judge::{
    EvalJudgeAnswer, EvalJudgeArtifact, EvalJudgeAsk, EvalJudgeAskOptions, EvalJudgeBeforeSend, EvalJudgeDecision,
    EvalJudgeMaterial, EvalJudgeOptions, EvalJudgeOutcome, EvalJudgeQuestion, EvalJudgeReply, eval_judge_question,
    grade_with_eval_judge, read_eval_judge_answer,
};
pub use load::{EvalSuiteFile, eval_rubric_revision, eval_suite_revision, load_eval_suites, parse_eval_suite};
pub use pattern::{
    EVAL_PATTERN_LIMITS, EVAL_PATTERNS_ARGUMENT, EvalPatternLimits, EvalPatternProgram, PatternProblem,
    eval_patterns_main,
};
pub use plan::{eval_answers_for, eval_graders_for, eval_trial_count, eval_trial_id, plan_eval_trials};
pub use prompt::{
    EVAL_GIVEN_STEP, eval_case_vars, eval_given_kind, eval_given_names, eval_prompt_issues, eval_prompt_result,
    eval_prompt_workflow,
};
pub use reduce::{EvalEventInput, ExperimentFold, ExperimentRefusal, experiment_refusal, reduce_experiment};
pub use report::{
    EvalCaseReport, EvalCaseVariant, EvalComparison, EvalComparisonVerdict, EvalCost, EvalCounts, EvalNotClearReason,
    EvalReport, EvalReportState, EvalVariantReport, describe_eval_comparison, eval_report,
};
pub use statistics::{
    CasePair, Interval, chance_of_no_difference, pass_rate_difference, pass_rate_difference_interval,
    pass_rate_interval,
};
pub use validate::{EvalOffers, EvalValidationContext, eval_protected_vars, validate_eval_suite};
pub use verdict::eval_trial_verdict;
