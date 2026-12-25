//! Fold a run's events into a RunState. Pure and deterministic.
//!
//! Steps, artifacts, human inputs and vars are keyed by ids and names that arrive in events. A key such
//! as `__proto__` or `constructor` is an ordinary record here, as it is in the TypeScript.

use indexmap::IndexMap;
use orrery_base::OrreryError;
use orrery_model::{
    AgentSessionOpenedForkPoint, Artifact, ChildRunLink, FileRestoreOutcome, HumanInputRequest, HumanInputRequestKind,
    HumanRequestedKind, OrreryEvent, OrreryEventPayload as Payload, OrreryEventType, RunCreated, RunOutcome, RunState,
    RunStatus, RunSummary, SkippedBranch, StepFilesRestored, StepFilesRestoredOutcome, StepOrigin, StepResult, StepRun,
    StepRunEffectReview, StepRunEffectReviewActor, StepRunFilesRestore, StepRunFilesRestoreEnded,
    StepRunFilesRestoreStarted, StepRunForkedFrom, StepRunForkedFromPoint, StepStatus,
};
use serde_json::json;

use super::actors::public_actor;

/// An id that is there and not empty.
fn given(id: &Option<String>) -> Option<String> {
    id.clone().filter(|id| !id.is_empty())
}

fn first_event(event: Option<&OrreryEvent>) -> Result<(&OrreryEvent, &RunCreated), OrreryError> {
    match event {
        Some(event) => match &event.payload {
            Payload::RunCreated(created) => Ok((event, created)),
            _ => Err(not_created(json!({ "first": event.event_type().as_str() }))),
        },
        None => Err(not_created(json!({}))),
    }
}

fn not_created(details: serde_json::Value) -> OrreryError {
    OrreryError::new("RUN_STATE", "cannot reduce: first event must be run.created").with_details(details)
}

pub fn reduce_run<'a>(events: impl IntoIterator<Item = &'a OrreryEvent>) -> Result<RunState, OrreryError> {
    let mut events = events.into_iter();
    let (first, created) = first_event(events.next())?;
    let summary = created_summary(first, created);
    let mut state = RunState {
        run: orrery_model::Run {
            id: summary.id,
            workflow_id: summary.workflow_id,
            workflow_version: summary.workflow_version,
            status: summary.status,
            outcome: None,
            request_id: summary.request_id,
            work_item_id: summary.work_item_id,
            parent_run_id: summary.parent_run_id,
            parent_step_run_id: given(&created.parent_step_run_id),
            workspace: created.workspace.clone(),
            vars: created.vars.clone(),
            overrides: summary.overrides,
            provenance: summary.provenance,
            checkpoint: summary.checkpoint,
            origin: summary.origin,
            coordinator: summary.coordinator,
            collaboration: summary.collaboration,
            dry_run: summary.dry_run,
            eval_trial: summary.eval_trial,
            one_off: summary.one_off,
            turn_limit: summary.turn_limit,
            started_by: summary.started_by,
            cancelled_by: None,
            error: None,
            created_at: summary.created_at,
            started_at: None,
            completed_at: None,
        },
        steps: IndexMap::new(),
        step_order: Vec::new(),
        artifacts: IndexMap::new(),
        human_inputs: IndexMap::new(),
        last_seq: first.seq,
    };
    if let Some(checkpoint) = &created.checkpoint {
        // A checkpoint attempt (#357) starts from the source's state at its checkpoint: the reused
        // steps completed, in history order, and the run continues by routing from the last one.
        for (key, value) in &checkpoint.vars {
            state.run.vars.insert(key.clone(), value.clone());
        }
        for artifact in &checkpoint.artifacts {
            state.artifacts.insert(artifact.id.clone(), artifact.clone());
        }
        for reused in &checkpoint.steps {
            let mut step = scheduled(
                &reused.step_run_id,
                &first.run_id,
                &reused.node_id,
                &reused.node_type,
                reused.attempt,
                &first.at,
            );
            step.status = StepStatus::Completed;
            step.result = Some(reused.result.clone());
            // The source's children stay the source's: an attempt owns none of them.
            step.reused_children = Some(reused.children.clone()).filter(|children| !children.is_empty());
            step.completed_at = Some(reused.completed_at.clone());
            step.reused_from = Some(reused.from.clone());
            step.iteration = reused.iteration;
            state.steps.insert(reused.step_run_id.clone(), step);
            state.step_order.push(reused.step_run_id.clone());
        }
    }
    for event in events {
        apply_event(&mut state, event)?;
    }
    Ok(state)
}

/// A step run as `step.scheduled` makes it.
fn scheduled(id: &str, run_id: &str, node_id: &str, node_type: &str, attempt: i64, at: &str) -> StepRun {
    StepRun {
        id: id.to_owned(),
        run_id: run_id.to_owned(),
        node_id: node_id.to_owned(),
        node_type: node_type.to_owned(),
        attempt,
        status: StepStatus::Scheduled,
        waiting_on: None,
        waiting_detail: None,
        iteration: None,
        agent_session_id: None,
        input_artifact_ids: Vec::new(),
        result: None,
        error: None,
        child_run_ids: Vec::new(),
        children: Vec::new(),
        reused_children: None,
        skipped_branches: Vec::new(),
        scheduled_at: at.to_owned(),
        started_at: None,
        completed_at: None,
        parked: false,
        dispatched: false,
        reused_from: None,
        forked_from: None,
        no_effect: false,
        file_checkpoint: None,
        files_restore: None,
        effect_review: None,
    }
}

fn step<'a>(state: &'a mut RunState, event: &OrreryEvent, id: &str) -> Result<&'a mut StepRun, OrreryError> {
    state.steps.get_mut(id).ok_or_else(|| {
        OrreryError::new(
            "RUN_STATE",
            format!("event {} refers to unknown step {id}", event.event_type()),
        )
        .with_details(json!({ "seq": event.seq }))
    })
}

fn stop_waiting(step: &mut StepRun) {
    step.waiting_on = None;
    step.waiting_detail = None;
}

fn result(step: &mut StepRun) -> &mut StepResult {
    step.result.get_or_insert_with(StepResult::default)
}

fn add_id(ids: &mut Vec<String>, id: &str) {
    if !ids.iter().any(|known| known == id) {
        ids.push(id.to_owned());
    }
}

/// Apply one event in place. Exported so live projections can stay incremental.
pub fn apply_event(state: &mut RunState, event: &OrreryEvent) -> Result<(), OrreryError> {
    state.last_seq = event.seq;
    let at = &event.at;
    match &event.payload {
        Payload::RunCreated(_) => {}
        Payload::RunStarted(_) => {
            state.run.status = RunStatus::Running;
            state.run.started_at = Some(at.clone());
        }
        Payload::RunPaused(_) => {
            state.run.status = RunStatus::Paused;
            // The open attempt paused on purpose; resume re-attempts it by design (#357).
            for step in state.steps.values_mut() {
                if matches!(
                    step.status,
                    StepStatus::Scheduled | StepStatus::Running | StepStatus::Waiting
                ) {
                    step.parked = true;
                }
            }
        }
        Payload::RunResumed(_) => state.run.status = RunStatus::Running,
        Payload::RunCompleted(p) => {
            state.run.status = RunStatus::Completed;
            state.run.outcome = Some(p.outcome);
            state.run.completed_at = Some(at.clone());
        }
        Payload::RunFailed(p) => {
            state.run.status = RunStatus::Failed;
            state.run.outcome = Some(RunOutcome::Failure);
            state.run.error = Some(p.error.clone());
            state.run.completed_at = Some(at.clone());
        }
        Payload::RunCancelled(p) => {
            state.run.status = RunStatus::Cancelled;
            state.run.outcome = Some(RunOutcome::Cancelled);
            state.run.completed_at = Some(at.clone());
            if let Some(actor) = &p.actor {
                state.run.cancelled_by = Some(public_actor(actor));
            }
        }
        Payload::VarsSet(p) => {
            for (key, value) in &p.vars {
                state.run.vars.insert(key.clone(), value.clone());
            }
        }
        Payload::StepScheduled(p) => {
            let mut step = scheduled(&p.step_run_id, &event.run_id, &p.node_id, &p.node_type, p.attempt, at);
            step.iteration = p.iteration;
            state.steps.insert(p.step_run_id.clone(), step);
            state.step_order.push(p.step_run_id.clone());
        }
        Payload::StepStarted(p) => {
            let step = step(state, event, &p.step_run_id)?;
            step.status = StepStatus::Running;
            step.started_at = Some(at.clone());
            step.input_artifact_ids = p.input_artifact_ids.clone();
            stop_waiting(step);
        }
        Payload::StepInputs(p) => {
            let step = step(state, event, &p.step_run_id)?;
            for id in &p.artifact_ids {
                add_id(&mut step.input_artifact_ids, id);
            }
        }
        Payload::StepWaiting(p) => {
            let step = step(state, event, &p.step_run_id)?;
            step.status = StepStatus::Waiting;
            step.waiting_on = Some(p.on.clone());
            step.waiting_detail = p.detail.clone();
            if state.run.status == RunStatus::Running {
                state.run.status = RunStatus::Waiting;
            }
        }
        Payload::StepCompleted(p) => {
            let step = step(state, event, &p.step_run_id)?;
            step.status = StepStatus::Completed;
            // Keep the union of artifact ids already recorded during the step (via
            // artifact.recorded) and those the executor's result repeats. Executors
            // such as decision nodes or plugins may record artifacts and then return
            // a result whose artifactIds is empty; the recorded ones must survive.
            let mut artifact_ids = step.result.take().map(|r| r.artifact_ids).unwrap_or_default();
            for id in &p.result.artifact_ids {
                add_id(&mut artifact_ids, id);
            }
            step.result = Some(StepResult {
                artifact_ids,
                ..p.result.clone()
            });
            step.completed_at = Some(at.clone());
            stop_waiting(step);
            back_to_running(state);
        }
        Payload::StepFailed(p) => {
            let step = step(state, event, &p.step_run_id)?;
            step.status = StepStatus::Failed;
            step.error = Some(p.error.clone());
            if p.effect.is_some() {
                step.no_effect = true;
            }
            step.completed_at = Some(at.clone());
            stop_waiting(step);
            back_to_running(state);
        }
        Payload::StepCancelled(p) => {
            let step = step(state, event, &p.step_run_id)?;
            step.status = StepStatus::Cancelled;
            step.completed_at = Some(at.clone());
        }
        Payload::StepSkipped(p) => {
            let step = step(state, event, &p.step_run_id)?;
            step.status = StepStatus::Skipped;
            step.completed_at = Some(at.clone());
        }
        Payload::StepEffectReviewed(p) => {
            // The TypeScript keeps the actor's `via` here too. No view and no reader of the state looks at
            // it, and the type of the state has no place for it.
            step(state, event, &p.step_run_id)?.effect_review = Some(StepRunEffectReview {
                decision: p.decision,
                at: at.clone(),
                note: p.note.clone(),
                actor: p.actor.as_ref().map(|actor| StepRunEffectReviewActor {
                    principal_id: actor.principal_id.clone(),
                    credential_id: actor.credential_id.clone(),
                }),
            });
        }
        Payload::AgentSessionOpened(p) => {
            let step = step(state, event, &p.step_run_id)?;
            step.agent_session_id = Some(p.session_id.clone());
            if let Some(fork) = &p.fork {
                step.forked_from = Some(StepRunForkedFrom {
                    step_run_id: fork.from_step_run_id.clone(),
                    point: fork.point.map(|point| match point {
                        AgentSessionOpenedForkPoint::Start => StepRunForkedFromPoint::Start,
                        AgentSessionOpenedForkPoint::End => StepRunForkedFromPoint::End,
                    }),
                    empty: fork.empty,
                });
            }
        }
        Payload::AgentTurnStarted(p) => {
            let step = step(state, event, &p.step_run_id)?;
            // Recorded before the prompt is sent, on whichever step the (possibly pooled) session
            // serves: durable evidence this attempt dispatched work to an agent (#357).
            step.dispatched = true;
            // The step's first checkpoint is where its files go back to.
            if step.file_checkpoint.is_none() {
                step.file_checkpoint = p.file_checkpoint.clone();
            }
        }
        Payload::StepFilesRestoreStarted(p) => {
            step(state, event, &p.step_run_id)?.files_restore =
                Some(StepRunFilesRestore::Started(StepRunFilesRestoreStarted {
                    at: at.clone(),
                    files: p.files.clone(),
                }));
        }
        Payload::StepFilesRestored(p) => {
            step(state, event, &p.step_run_id)?.files_restore = Some(StepRunFilesRestore::Ended(restored(p, at)));
        }
        Payload::AgentUpdate(_)
        | Payload::AgentFileObserved(_)
        | Payload::AgentSessionControlled(_)
        | Payload::AgentPermission(_)
        | Payload::AgentMemoryMarked(_)
        | Payload::AgentPeerDelivered(_)
        | Payload::HookRan(_)
        | Payload::AgentFsAuthorized(_)
        | Payload::AgentFsCompleted(_)
        | Payload::AgentTurnCompleted(_)
        | Payload::AgentSessionClosed(_)
        | Payload::ArtifactRejected(_)
        | Payload::PlanSignalsRejected(_)
        | Payload::LoopIteration(_) => {}
        Payload::ArtifactRecorded(p) => {
            state.artifacts.insert(p.artifact.id.clone(), p.artifact.clone());
            if let Some(step) = state.steps.get_mut(&p.step_run_id) {
                add_id(&mut result(step).artifact_ids, &p.artifact.id);
            }
        }
        Payload::DecisionResolved(p) => {
            result(step(state, event, &p.step_run_id)?).choice = Some(p.choice.clone());
        }
        Payload::ChildSpawned(p) => {
            let step = step(state, event, &p.step_run_id)?;
            step.child_run_ids.push(p.child_run_id.clone());
            step.children.push(ChildRunLink {
                run_id: p.child_run_id.clone(),
                branch: p.branch.clone(),
                work_item_id: given(&p.work_item_id),
                resumed: p.resumed.filter(|resumed| *resumed),
                status: None,
                outcome: None,
            });
            // A branch skipped by an earlier pass of this step is no longer skipped once it starts.
            step.skipped_branches
                .retain(|skipped| Some(&skipped.branch) != p.branch.as_ref());
        }
        Payload::BranchSkipped(p) => {
            let skipped = &mut step(state, event, &p.step_run_id)?.skipped_branches;
            let entry = SkippedBranch {
                branch: p.branch.clone(),
                reason: p.reason,
                work_item_id: given(&p.work_item_id),
            };
            match skipped.iter_mut().find(|known| known.branch == entry.branch) {
                Some(known) => *known = entry,
                None => skipped.push(entry),
            }
        }
        Payload::ChildFinished(p) => {
            let children = &mut step(state, event, &p.step_run_id)?.children;
            if let Some(link) = children.iter_mut().find(|child| child.run_id == p.child_run_id) {
                link.status = Some(p.status);
                if p.outcome.is_some() {
                    link.outcome = p.outcome;
                }
            }
        }
        Payload::HumanRequested(p) => {
            let request = HumanInputRequest {
                id: p.request_id.clone(),
                run_id: event.run_id.clone(),
                step_run_id: p.step_run_id.clone(),
                kind: match p.kind {
                    HumanRequestedKind::Decision => HumanInputRequestKind::Decision,
                    HumanRequestedKind::Permission => HumanInputRequestKind::Permission,
                    HumanRequestedKind::Question => HumanInputRequestKind::Question,
                },
                question: p.question.clone(),
                options: p.options.clone(),
                context: p.context.clone(),
                live_decision: p.live_decision.clone(),
                answer: None,
                requested_at: at.clone(),
                answered_at: None,
                answered_by: None,
            };
            state.human_inputs.insert(p.request_id.clone(), request);
        }
        Payload::ContinuationRecorded(p) => {
            if let Some(d) = &p.decision {
                journal_decision(state, &d.request_id, &d.step_run_id, &d.answer, at)?;
            }
        }
        Payload::RevisionRecorded(p) => {
            if let Some(d) = &p.decision {
                journal_decision(state, &d.request_id, &d.step_run_id, &d.answer, at)?;
            }
        }
        Payload::HumanAnswered(p) => {
            if let Some(request) = state.human_inputs.get_mut(&p.request_id) {
                request.answer = Some(p.answer.clone());
                request.answered_at = Some(at.clone());
                if let Some(actor) = &p.actor {
                    request.answered_by = Some(public_actor(actor));
                }
            }
        }
    }
    Ok(())
}

fn back_to_running(state: &mut RunState) {
    if state.run.status == RunStatus::Waiting {
        state.run.status = RunStatus::Running;
    }
}

fn restored(p: &StepFilesRestored, at: &str) -> StepRunFilesRestoreEnded {
    StepRunFilesRestoreEnded {
        outcome: match p.outcome {
            StepFilesRestoredOutcome::Restored => FileRestoreOutcome::Restored,
            StepFilesRestoredOutcome::Partial => FileRestoreOutcome::Partial,
            StepFilesRestoredOutcome::Uncertain => FileRestoreOutcome::Uncertain,
            StepFilesRestoredOutcome::Failed => FileRestoreOutcome::Failed,
            StepFilesRestoredOutcome::Withdrawn => FileRestoreOutcome::Withdrawn,
        },
        checkpoint: p.checkpoint.clone(),
        files: p.files.clone(),
        skipped_links: p.skipped_links,
        not_restored: p.not_restored.clone(),
        reason: p.reason.clone(),
        at: at.to_owned(),
    }
}

/// The answer a continuation or revision journal records with its boundary.
fn journal_decision(
    state: &mut RunState,
    request_id: &str,
    step_run_id: &str,
    answer: &str,
    at: &str,
) -> Result<(), OrreryError> {
    let request = state
        .human_inputs
        .get_mut(request_id)
        .filter(|request| request.step_run_id == step_run_id && request.answer.is_none())
        .ok_or_else(|| OrreryError::new("RUN_STATE", "journal gate decision does not match its boundary"))?;
    request.answer = Some(answer.to_owned());
    request.answered_at = Some(at.to_owned());
    Ok(())
}

/// Human-input requests still waiting for an answer. A request is no longer pending once its run
/// finished (e.g. was cancelled while parked) or its step was cancelled (the run was resumed without
/// an answer and asked again), even though it never got an answer.
pub fn pending_human_inputs(state: &RunState) -> Vec<&HumanInputRequest> {
    if matches!(
        state.run.status,
        RunStatus::Completed | RunStatus::Failed | RunStatus::Cancelled
    ) {
        return Vec::new();
    }
    let waiting = |id: &str| {
        state
            .steps
            .get(id)
            .is_some_and(|step| step.status == StepStatus::Waiting)
    };
    in_key_order(&state.human_inputs)
        .filter(|request| request.answer.is_none() && waiting(&request.step_run_id))
        .collect()
}

/// `isTerminalStatus` of packages/engine/src/orchestrator.ts: the run can no longer change.
pub fn is_terminal_status(status: RunStatus) -> bool {
    matches!(status, RunStatus::Completed | RunStatus::Failed | RunStatus::Cancelled)
}

/// `isTerminal`.
pub fn is_terminal(state: &RunState) -> bool {
    is_terminal_status(state.run.status)
}

/// Latest step run for a node (highest attempt / most recently scheduled).
pub fn latest_step_for_node<'a>(state: &'a RunState, node_id: &str) -> Option<&'a StepRun> {
    state
        .step_order
        .iter()
        .rev()
        .filter_map(|id| state.steps.get(id))
        .find(|step| step.node_id == node_id)
}

/// Artifacts visible in a run, newest version per name first.
pub fn artifacts_by_name(state: &RunState) -> IndexMap<&str, &Artifact> {
    let mut out: IndexMap<&str, &Artifact> = IndexMap::new();
    for artifact in in_key_order(&state.artifacts) {
        let known = out.get(artifact.name.as_str());
        let newer = known.is_none_or(|known| {
            known.version < artifact.version
                || (known.version == artifact.version
                    && orrery_js::string::compare(&known.created_at, &artifact.created_at).is_lt())
        });
        if newer {
            out.insert(&artifact.name, artifact);
        }
    }
    out
}

/// The only event types that can move a field of RunSummary. Listings project a run from these alone,
/// so they never touch the `agent.update` bulk of a log. Keep in sync with `reduce_run_summary` (and
/// with `apply_event`, which it mirrors).
pub const RUN_SUMMARY_EVENT_TYPES: [OrreryEventType; 10] = [
    OrreryEventType::RunCreated,
    OrreryEventType::RunStarted,
    OrreryEventType::RunPaused,
    OrreryEventType::RunResumed,
    OrreryEventType::RunCompleted,
    OrreryEventType::RunFailed,
    OrreryEventType::RunCancelled,
    OrreryEventType::StepWaiting,
    OrreryEventType::StepCompleted,
    OrreryEventType::StepFailed,
];

/// Narrow a full run projection to its summary.
pub fn run_summary(state: &RunState) -> RunSummary {
    let run = &state.run;
    RunSummary {
        id: run.id.clone(),
        workflow_id: run.workflow_id.clone(),
        workflow_version: run.workflow_version.clone(),
        status: run.status,
        outcome: run.outcome,
        request_id: given(&run.request_id),
        work_item_id: given(&run.work_item_id),
        parent_run_id: given(&run.parent_run_id),
        overrides: run.overrides.clone(),
        // As in the TypeScript: only `reduce_run_summary` carries it.
        provenance: None,
        checkpoint: run.checkpoint.clone(),
        origin: run.origin.clone(),
        coordinator: run.coordinator.clone(),
        collaboration: run.collaboration.clone(),
        dry_run: run.dry_run.clone(),
        eval_trial: run.eval_trial.clone(),
        one_off: run.one_off.clone(),
        turn_limit: run.turn_limit.clone(),
        started_by: run.started_by.clone(),
        cancelled_by: run.cancelled_by.clone(),
        created_at: run.created_at.clone(),
        started_at: given(&run.started_at),
        completed_at: given(&run.completed_at),
    }
}

/// The summary of a run that has only been created.
fn created_summary(event: &OrreryEvent, created: &RunCreated) -> RunSummary {
    RunSummary {
        id: event.run_id.clone(),
        workflow_id: created.workflow_id.clone(),
        workflow_version: created.workflow_version.clone(),
        status: RunStatus::Created,
        outcome: None,
        request_id: given(&created.request_id),
        work_item_id: given(&created.work_item_id),
        parent_run_id: given(&created.parent_run_id),
        overrides: created.overrides.clone(),
        provenance: created.provenance.clone(),
        checkpoint: created.checkpoint.as_ref().map(|checkpoint| StepOrigin {
            run_id: checkpoint.run_id.clone(),
            step_run_id: checkpoint.step_run_id.clone(),
        }),
        origin: created.origin.clone(),
        coordinator: created.coordinator.clone(),
        collaboration: created.collaboration.clone(),
        dry_run: created.dry_run.clone(),
        eval_trial: created.eval_trial.clone(),
        one_off: created.one_off.clone(),
        turn_limit: created.turn_limit.clone(),
        started_by: created.actor.as_ref().map(public_actor),
        cancelled_by: None,
        created_at: event.at.clone(),
        started_at: None,
        completed_at: None,
    }
}

/// Fold a run's `RUN_SUMMARY_EVENT_TYPES` events into a RunSummary. Equivalent to
/// `run_summary(&reduce_run(all_events)?)` but needs only the filtered events; events of other types
/// are ignored, so a full log works too.
pub fn reduce_run_summary<'a>(events: impl IntoIterator<Item = &'a OrreryEvent>) -> Result<RunSummary, OrreryError> {
    let mut events = events.into_iter();
    let (first, created) = first_event(events.next())?;
    let mut summary = created_summary(first, created);
    for event in events {
        let at = &event.at;
        match &event.payload {
            Payload::RunStarted(_) => {
                summary.status = RunStatus::Running;
                summary.started_at = Some(at.clone());
            }
            Payload::RunPaused(_) => summary.status = RunStatus::Paused,
            Payload::RunResumed(_) => summary.status = RunStatus::Running,
            Payload::RunCompleted(p) => {
                summary.status = RunStatus::Completed;
                summary.outcome = Some(p.outcome);
                summary.completed_at = Some(at.clone());
            }
            Payload::RunFailed(_) => {
                summary.status = RunStatus::Failed;
                summary.outcome = Some(RunOutcome::Failure);
                summary.completed_at = Some(at.clone());
            }
            Payload::RunCancelled(p) => {
                summary.status = RunStatus::Cancelled;
                summary.outcome = Some(RunOutcome::Cancelled);
                summary.completed_at = Some(at.clone());
                if let Some(actor) = &p.actor {
                    summary.cancelled_by = Some(public_actor(actor));
                }
            }
            Payload::StepWaiting(_) if summary.status == RunStatus::Running => summary.status = RunStatus::Waiting,
            Payload::StepCompleted(_) | Payload::StepFailed(_) if summary.status == RunStatus::Waiting => {
                summary.status = RunStatus::Running;
            }
            _ => {}
        }
    }
    Ok(summary)
}

/// `Object.values(record)`: whole-number keys first, in order, then the others as they were added.
fn in_key_order<T>(record: &IndexMap<String, T>) -> impl Iterator<Item = &T> {
    let mut numbered: Vec<(u32, &T)> = record
        .iter()
        .filter_map(|(key, value)| Some((orrery_js::json::array_index(key)?, value)))
        .collect();
    numbered.sort_by_key(|(index, _)| *index);
    let named = record
        .iter()
        .filter(|(key, _)| orrery_js::json::array_index(key).is_none())
        .map(|(_, value)| value);
    numbered.into_iter().map(|(_, value)| value).chain(named)
}
