//! What a new run started after a completed step of a failed run reuses (#357), read from the source's
//! authoritative log. From packages/engine/src/checkpoint-attempt.ts. The run itself is created by the
//! orchestrator's `start_checkpoint_attempt`; this module only reads.

use indexmap::{IndexMap, IndexSet};
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_core::events::reduce_run;
use orrery_model::{
    Artifact, OrreryEvent, OrreryEventPayload, RecoveryAssessment, RecoveryBlocker, RecoveryKind, RecoveryOption,
    RecoveryReadiness, ReusedStep, RunCheckpoint, RunState, StepOrigin, StepStatus,
};
use orrery_store::{Stores, execution_events};

use crate::recovery_preview::{RecoveryPreviewOptions, preview_recovery};

pub struct CheckpointSeedOptions<'a> {
    /// The checkpoint: a step run id, or a node id that names exactly one. The latest usable one when
    /// absent.
    pub checkpoint: Option<String>,
    /// Who asks; a run that recorded its creator is recovered only by that principal.
    pub principal_id: Option<String>,
    /// The lease this caller holds on the source while it reads, which does not count as a block.
    pub lease_holder: Option<String>,
    /// New step run ids for the reused steps.
    pub new_step_id: &'a dyn Fn() -> String,
}

#[derive(Debug)]
pub struct CheckpointSeed {
    pub seed: RunCheckpoint,
    /// The source's authoritative state (private payloads included).
    pub source: RunState,
    pub assessment: RecoveryAssessment,
}

fn sentences(blockers: &[RecoveryBlocker]) -> String {
    let sentences: Vec<&str> = blockers.iter().map(|blocker| blocker.text()).collect();
    sentences.join(" ")
}

/// `RECOVERY_BLOCKED` for a checkpoint attempt of `run_id` that cannot start: the blockers, and each
/// one's operator sentence in the message, so whoever reads only the message knows why and what to do
/// instead.
pub fn checkpoint_blocked(run_id: &str, option: Option<&RecoveryOption>) -> OrreryError {
    let blockers = option.map(|option| option.blockers.as_slice()).unwrap_or_default();
    let message = format!(
        "run {run_id} cannot be recovered from a checkpoint: {}",
        sentences(blockers)
    );
    let mut details = json!({ "runId": run_id, "blockers": blockers });
    let step = option.and_then(|option| option.checkpoint_step_run_id.as_ref());
    if let Some(step) = step.filter(|step| !step.is_empty()) {
        details["checkpointStepRunId"] = json!(step);
    }
    OrreryError::new(ErrorCode::RecoveryBlocked, message.trim()).with_details(details)
}

/// What makes a run's recorded history impossible to continue: Resume refuses these up front with the
/// preview's operator sentences (#357), rather than with the lower-level refusal the interpreter would
/// reach once it tried to load them.
const VERSION_BLOCKERS: &[RecoveryBlocker] = &[
    RecoveryBlocker::WorkflowMissing,
    RecoveryBlocker::WorkflowRevisionMismatch,
    RecoveryBlocker::GenerationMissing,
    RecoveryBlocker::ExecutionInputsMissing,
];

/// Fails when Resume of `run_id` (and every run it would re-drive) cannot continue on the workflow
/// version, configuration generation or launch inputs it recorded: with the codes the interpreter has
/// always refused these with (`WORKFLOW_VERSION_NOT_FOUND` for a definition that is gone, else
/// `RUN_STATE`), now with the operator sentences and the blockers in the details. Read-only, without
/// opening artifacts. Everything else (a lease, an unreviewed effect, a finished run) is left to the
/// interpreter's own refusals, which are already specific.
pub async fn resume_blocked(stores: &Stores, run_id: &str) -> Result<()> {
    let options = RecoveryPreviewOptions {
        artifacts: false,
        ..RecoveryPreviewOptions::default()
    };
    let assessment = preview_recovery(stores, run_id, options).await?;
    let resume = assessment
        .options
        .iter()
        .find(|option| option.kind == RecoveryKind::Resume);
    let mut blockers: Vec<RecoveryBlocker> = Vec::new();
    for blocker in resume.map(|option| option.blockers.as_slice()).unwrap_or_default() {
        if VERSION_BLOCKERS.contains(blocker) && !blockers.contains(blocker) {
            blockers.push(*blocker);
        }
    }
    if blockers.is_empty() {
        return Ok(());
    }
    let code = if blockers.contains(&RecoveryBlocker::WorkflowMissing) {
        ErrorCode::WorkflowVersionNotFound
    } else {
        ErrorCode::RunState
    };
    let message = format!("run {run_id} cannot be resumed: {}", sentences(&blockers));
    Err(OrreryError::new(code, message).with_details(json!({ "runId": run_id, "blockers": blockers })))
}

/// The checkpoint-attempt seed for `source_run_id`, or `RECOVERY_BLOCKED` with the preview's reasons.
/// Unverified is not refused here: the interpreter checks what the preview could not (the recorded
/// generation restores) when it creates and drives the attempt.
pub async fn checkpoint_seed(
    stores: &Stores,
    source_run_id: &str,
    options: CheckpointSeedOptions<'_>,
) -> Result<CheckpointSeed> {
    let run_state = |message: String| OrreryError::new(ErrorCode::RunState, message);
    let preview = RecoveryPreviewOptions {
        checkpoint: options.checkpoint,
        principal_id: options.principal_id,
        lease_holder: options.lease_holder,
        ..RecoveryPreviewOptions::default()
    };
    let assessment = preview_recovery(stores, source_run_id, preview).await?;
    let option = assessment
        .options
        .iter()
        .find(|option| option.kind == RecoveryKind::CheckpointAttempt);
    let usable = option.filter(|option| option.readiness != RecoveryReadiness::Blocked);
    let chosen = usable.and_then(|option| option.checkpoint_step_run_id.clone());
    let Some(checkpoint_step_run_id) = chosen.filter(|id| !id.is_empty()) else {
        return Err(checkpoint_blocked(source_run_id, option));
    };
    let checkpoint = assessment
        .checkpoints
        .iter()
        .find(|checkpoint| checkpoint.step_run_id == checkpoint_step_run_id)
        .ok_or_else(|| {
            run_state(format!(
                "run {source_run_id} has no checkpoint {checkpoint_step_run_id}"
            ))
        })?;

    let events = execution_events(stores.events.read(source_run_id).await?, &*stores.execution).await?;
    let source = reduce_run(&events)?;
    let mut steps = Vec::with_capacity(checkpoint.reused.len());
    for reused in &checkpoint.reused {
        let step = source.steps.get(&reused.step_run_id);
        let completed = step
            .filter(|step| step.status == StepStatus::Completed)
            .and_then(|step| {
                let at = step.completed_at.as_ref().filter(|at| !at.is_empty())?;
                Some((step, step.result.as_ref()?, at))
            });
        let Some((step, result, completed_at)) = completed else {
            return Err(run_state(format!(
                "run {source_run_id} step {} is not a completed step",
                reused.step_run_id
            )));
        };
        steps.push(ReusedStep {
            step_run_id: (options.new_step_id)(),
            // A step a checkpoint attempt itself reused keeps pointing at the attempt that ran it.
            from: step.reused_from.clone().unwrap_or_else(|| StepOrigin {
                run_id: source_run_id.to_owned(),
                step_run_id: step.id.clone(),
            }),
            node_id: step.node_id.clone(),
            node_type: step.node_type.clone(),
            attempt: step.attempt,
            iteration: step.iteration,
            result: result.clone(),
            // A step the source itself reused lists its origin's children as history only.
            children: step.reused_children.as_ref().unwrap_or(&step.children).clone(),
            completed_at: completed_at.clone(),
        });
    }
    if steps.last().map(|step| &step.node_id) != Some(&checkpoint.node_id) {
        return Err(run_state(format!(
            "run {source_run_id}: checkpoint {checkpoint_step_run_id} is not the last reused step"
        )));
    }

    let artifacts = artifacts_of(stores, &source, &steps).await?;
    // The step was found above: it is the last one reused.
    let reused_from = source
        .steps
        .get(&checkpoint_step_run_id)
        .and_then(|step| step.reused_from.clone());
    let origin = reused_from.unwrap_or_else(|| StepOrigin {
        run_id: source_run_id.to_owned(),
        step_run_id: checkpoint_step_run_id.clone(),
    });
    let vars = vars_at(stores, &events, &origin).await?;
    Ok(CheckpointSeed {
        seed: RunCheckpoint {
            run_id: source_run_id.to_owned(),
            step_run_id: checkpoint_step_run_id,
            steps,
            artifacts,
            vars,
        },
        source,
        assessment,
    })
}

async fn artifacts_of(stores: &Stores, source: &RunState, steps: &[ReusedStep]) -> Result<Vec<Artifact>> {
    let ids: IndexSet<&String> = steps.iter().flat_map(|step| &step.result.artifact_ids).collect();
    let mut artifacts = Vec::with_capacity(ids.len());
    for id in ids {
        let artifact = match source.artifacts.get(id) {
            Some(artifact) => Some(artifact.clone()),
            None => stores.artifacts.get(id).await?,
        };
        artifacts.push(artifact.ok_or_else(|| {
            let message = format!("artifact {id} reused by the checkpoint is missing");
            OrreryError::new(ErrorCode::ArtifactMissing, message)
        })?);
    }
    Ok(artifacts)
}

/// The vars as they stood when the checkpoint step completed, in the run that ran it. A step the source
/// itself reused never completed there, so its snapshot is read from the attempt that ran it, not from
/// the source's seed (which holds the vars of the source's own checkpoint).
async fn vars_at(stores: &Stores, source: &[OrreryEvent], origin: &StepOrigin) -> Result<IndexMap<String, Json>> {
    let ran_here = source.first().is_some_and(|first| {
        matches!(first.payload, OrreryEventPayload::RunCreated(_)) && first.run_id == origin.run_id
    });
    let read;
    let events = if ran_here {
        source
    } else {
        read = execution_events(stores.events.read(&origin.run_id).await?, &*stores.execution).await?;
        &read
    };
    let completed = events.iter().position(|event| {
        matches!(&event.payload, OrreryEventPayload::StepCompleted(done) if done.step_run_id == origin.step_run_id)
    });
    let Some(history) = completed.and_then(|at| events.get(..=at)) else {
        let message = format!("run {} has no completion for {}", origin.run_id, origin.step_run_id);
        return Err(OrreryError::new(ErrorCode::RunState, message)
            .with_details(json!({ "runId": origin.run_id, "stepRunId": origin.step_run_id })));
    };
    Ok(reduce_run(history)?.run.vars)
}
