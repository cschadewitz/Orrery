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
    EVAL_GIVEN_STEP, EvalArtifact, EvalCheckOptions, EvalJudgeArtifact, EvalJudgeAsk, EvalJudgeBeforeSend,
    EvalJudgeMaterial, EvalJudgeOptions, EvalJudgeOutcome, EvalPatternProgram, GradableTrial, eval_graders_for,
    eval_prompt_result, grade_with_built_in_checks, grade_with_eval_judge, newest_eval_artifacts,
};
use orrery_core::workflow::{UnlistedWorkflowKind, unlisted_workflow_kind};
use orrery_model::evals::EvalTrialState;
use orrery_model::{
    Artifact, EVAL_GIVEN_NODE, EvalCase, EvalGrade, EvalGradeVerdict, EvalGrader, EvalSuite, JudgeGrader, RunState,
};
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
    let Some(artifacts) = artifacts_of(orchestrator, &tree).await else {
        // Nothing is decided and no judge is asked. The trial can be graded again.
        let ungraded = graders.iter().map(|grader| EvalGrade {
            grader_id: grader.id().to_owned(),
            verdict: EvalGradeVerdict::Ungraded,
            score: None,
            reason: "The workflow of this trial could not be read, so its result cannot be told from what the \
                     case gave."
                .to_owned(),
            judge: None,
        });
        return Ok(Some(ungraded.collect()));
    };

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

/// What a run made. When a case gives a prompt an artifact of the name it is to produce (#2472), that
/// one is left out: a prompt that made nothing must not be graded on what it was given. `None` when
/// the workflow that says which name that is cannot be read: then nothing here can be told apart.
async fn made_by(orchestrator: &Orchestrator, state: &RunState) -> Option<Vec<Artifact>> {
    let given = |artifact: &Artifact| artifact.produced_by.node_id.as_deref() == Some(EVAL_GIVEN_STEP);
    let run = &state.run;
    let of_a_prompt = unlisted_workflow_kind(&run.workflow_id) == Some(UnlistedWorkflowKind::EvalPrompt);
    let all = || state.artifacts.values().cloned();
    if !of_a_prompt || !state.artifacts.values().any(given) {
        return Some(all().collect());
    }
    let workflows = &orchestrator.stores().workflows;
    let definition = workflows.get(&run.workflow_id, &run.workflow_version).await;
    let definition = definition.ok().flatten()?;
    let step = definition.nodes.get(EVAL_GIVEN_STEP);
    // A person's own workflow under such an id may have a step of that name.
    if step.is_none_or(|step| step.r#type() != EVAL_GIVEN_NODE) {
        return Some(all().collect());
    }
    let result = eval_prompt_result(&definition)?;
    let made = all().filter(|artifact| artifact.name != result || !given(artifact));
    Some(made.collect())
}

/// Every artifact of the tree; the newest of each name with its body, unless that cannot be read.
/// `None` when what one of its runs made cannot be told.
async fn artifacts_of(orchestrator: &Orchestrator, tree: &[RunState]) -> Option<Vec<EvalArtifact>> {
    let mut all = Vec::new();
    for state in tree {
        all.extend(made_by(orchestrator, state).await?);
    }
    let newest = newest_eval_artifacts(&all).into_values().cloned();
    let read = join_all(newest.map(async |artifact| {
        let content = orchestrator.stores().artifacts.content(&artifact.id).await.ok();
        EvalArtifact { artifact, content }
    }));
    Some(read.await)
}
