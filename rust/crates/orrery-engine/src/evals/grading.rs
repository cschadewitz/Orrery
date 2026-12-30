//! Grading one finished trial (#2471): what its run made, read back from the store, given to the
//! built-in checks (#2467) and to the suite's judges (#2468).
//!
//! A judge is sent only the artifacts its grader names. What allows even those to leave is the person
//! who started the suite that names them; taking protected values out is a second line, never that
//! permission. No more than [`JUDGES`] are asked at once for one experiment.

use std::collections::HashMap;
use std::rc::Rc;

use futures_util::future::join_all;
use orrery_base::{Json, OrreryError, Result};
use orrery_core::evals::{
    EvalArtifact, EvalCheckOptions, EvalJudgeArtifact, EvalJudgeAsk, EvalJudgeBeforeSend, EvalJudgeMaterial,
    EvalJudgeOptions, EvalJudgeOutcome, EvalPatternProgram, GradableTrial, eval_graders_for,
    grade_with_built_in_checks, grade_with_eval_judge, newest_eval_artifacts,
};
use orrery_model::evals::EvalTrialState;
use orrery_model::{EvalCase, EvalGrade, EvalGradeVerdict, EvalGrader, EvalSuite, JudgeGrader, RunState};
use orrery_run::orchestrator::Orchestrator as _;
use orrery_store::{protected_needles, redact_execution_value};
use tokio::sync::Semaphore;

use super::runner::{GradeTrial, TrialSignals};
use super::trial_runs::run_tree;
use crate::orchestrator::Orchestrator;

/// Judges asked at once: each is an agent process of its own.
const JUDGES: usize = 2;

#[derive(Clone)]
pub struct EvalGradingOptions {
    pub orchestrator: Rc<Orchestrator>,
    pub suite: Rc<EvalSuite>,
    pub ask: EvalJudgeAsk,
    /// Awaited right before each question is sent. An error keeps it from being sent and fails the
    /// grading.
    pub before_send: Option<EvalJudgeBeforeSend>,
    /// Tries the patterns of `text` graders.
    pub patterns: Option<EvalPatternProgram>,
}

/// `cancel` stops judges. What they had cost is still recorded, on a grade that says nothing was
/// decided. `stop` stops them too, and then there are no grades unless every judge had already answered.
pub fn eval_grading(options: EvalGradingOptions) -> GradeTrial {
    let grading = Rc::new((options, Semaphore::new(JUDGES)));
    Rc::new(move |trial, signals| {
        let grading = grading.clone();
        Box::pin(async move { grade(&grading.0, &grading.1, trial, signals).await })
    })
}

async fn grade(
    options: &EvalGradingOptions,
    slots: &Semaphore,
    trial: EvalTrialState,
    signals: TrialSignals,
) -> Result<Option<Vec<EvalGrade>>> {
    let EvalGradingOptions {
        orchestrator, suite, ..
    } = options;
    let case = suite.cases.iter().find(|case| case.id == trial.plan.case_id);
    let (Some(case), Some(run_id)) = (case, &trial.run_id) else {
        return Err(OrreryError::plain(format!(
            "trial {} has no run to grade",
            trial.plan.trial_id
        )));
    };
    let graders: Vec<EvalGrader> = eval_graders_for(suite, case).cloned().collect();
    let state = orchestrator.get_state(run_id).await?;
    let tree = run_tree(orchestrator, state.clone()).await?;
    let secrets = protected_in(orchestrator, &tree).await?;
    let artifacts = artifacts_of(orchestrator, &tree).await;

    let redact = |text: &str| match &*secrets {
        [] => text.to_owned(),
        secrets => match redact_execution_value(&Json::String(text.to_owned()), secrets, false) {
            Json::String(redacted) => redacted,
            other => other.to_string(),
        },
    };
    let gradable = GradableTrial {
        case,
        state: &state,
        outcome: trial.outcome,
        artifacts: &artifacts,
        duration_ms: trial.duration_ms,
        usage: trial.usage.as_ref(),
        redact: &redact,
    };
    let checked =
        grade_with_built_in_checks(&graders, &gradable, &EvalCheckOptions::new(options.patterns.clone())).await;
    let mut grades: HashMap<String, EvalGrade> = checked
        .into_iter()
        .map(|grade| (grade.grader_id.clone(), grade))
        .collect();

    let shown: Vec<EvalJudgeArtifact> = artifacts.into_iter().map(shown).collect();
    let needles = protected_needles(&secrets);
    let judges = graders.iter().filter_map(|grader| match grader {
        EvalGrader::Judge(judge) => Some(ask(options, slots, judge, case, &shown, &needles, &signals)),
        _ => None,
    });
    // Every one to its end, so that no agent is left without anybody who stops it.
    let judged = join_all(judges).await.into_iter().collect::<Result<Vec<_>>>()?;
    for grade in judged {
        let Some(grade) = grade else { return Ok(None) };
        grades.insert(grade.grader_id.clone(), grade);
    }
    // In the suite's order, whatever answered first.
    Ok(Some(
        graders.iter().filter_map(|grader| grades.remove(grader.id())).collect(),
    ))
}

/// A judge's grade, or nothing when Orrery stopped before there was one.
async fn ask(
    options: &EvalGradingOptions,
    slots: &Semaphore,
    judge: &JudgeGrader,
    case: &EvalCase,
    artifacts: &[EvalJudgeArtifact],
    secrets: &[String],
    signals: &TrialSignals,
) -> Result<Option<EvalGrade>> {
    let _slot = slots.acquire().await;
    let material = EvalJudgeMaterial {
        case,
        artifacts,
        secrets,
    };
    let asking = EvalJudgeOptions {
        signal: Some(signals.either()),
        before_send: options.before_send.clone(),
        ..Default::default()
    };
    Ok(
        match grade_with_eval_judge(judge, &material, &options.ask, asking).await? {
            EvalJudgeOutcome::Grade(grade) => Some(grade),
            EvalJudgeOutcome::Cancelled { .. } if !signals.cancel.aborted() => None,
            EvalJudgeOutcome::Cancelled { judge: asked } => Some(EvalGrade {
                grader_id: judge.id.clone(),
                verdict: EvalGradeVerdict::Ungraded,
                score: None,
                reason: "Grading was stopped before the judge answered.".to_owned(),
                judge: asked,
            }),
        },
    )
}

fn shown(EvalArtifact { artifact, content }: EvalArtifact) -> EvalJudgeArtifact {
    EvalJudgeArtifact {
        name: artifact.name,
        kind: artifact.kind,
        version: artifact.version,
        created_at: artifact.created_at,
        text: content.filter(|content| !content.contains('\0')),
    }
}

/// What the tree's runs treat as protected, as their launch records have it.
async fn protected_in(orchestrator: &Orchestrator, tree: &[RunState]) -> Result<Vec<Json>> {
    let mut secrets = Vec::new();
    for state in tree {
        if let Some(inputs) = orchestrator.stores().execution.get_inputs(&state.run.id).await? {
            secrets.extend(inputs.secrets);
        }
    }
    Ok(secrets)
}

/// Every artifact of the tree; the newest of each name with its body, unless that cannot be read.
async fn artifacts_of(orchestrator: &Orchestrator, tree: &[RunState]) -> Vec<EvalArtifact> {
    let all: Vec<_> = tree
        .iter()
        .flat_map(|state| state.artifacts.values().cloned())
        .collect();
    let newest = newest_eval_artifacts(&all).into_values().cloned();
    join_all(newest.map(async |artifact| {
        let content = orchestrator.stores().artifacts.content(&artifact.id).await.ok();
        EvalArtifact { artifact, content }
    }))
    .await
}
