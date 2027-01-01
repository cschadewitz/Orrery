//! Recovery eligibility and previews (#357), from packages/core/src/model/recovery.ts. Pure and
//! read-only.
//!
//! Three ways back from interrupted, failed or uncertain work, never presented as each other:
//!
//! - **Resume** re-drives an existing run that has not ended, from its own log. An interrupted step
//!   is attempted again as a new attempt; the earlier attempt's effects are not undone. It is the
//!   same run, so an answer it already recorded still stands.
//! - **New run** is an intentional fresh execution of the workflow. It reuses nothing.
//! - **Checkpoint attempt** is a separately identified new run that would start after one completed
//!   step attempt of a failed run, reusing that point's recorded results and artifacts, with
//!   provenance links back to the original.
//!
//! Nothing here mutates history or decides that an effect happened. A step that started, did not
//! complete, was not paused on purpose and can act outside Orrery is reported as an *uncertain
//! effect*: until an operator records a review (`step.effect.reviewed`), nothing runs it again, and
//! the interpreter refuses to on its own (`needs_effect_review`). What the read path cannot confirm
//! (a recorded configuration generation actually restoring) is reported as *unverified*, never as
//! available.

use indexmap::IndexMap;
use orrery_base::{OrreryError, Result};
use serde_json::json;

use crate::{
    EffectReviewDecision, FileRestoreOutcome, FileRestoreStatus, HumanInputRequest, RecoveryAssessment,
    RecoveryAssessmentDrift, RecoveryBlocker, RecoveryCheckpoint, RecoveryEffect, RecoveryKind, RecoveryOption,
    RecoveryReadiness, RecoveryStep, RecoveryStepFilesRestore, RecoveryStepFilesRestoreState, RecoveryStepReview,
    RecoveryUnverified, RunState, RunStatus, StepRun, StepRunFilesRestore, StepStatus,
};

impl RecoveryBlocker {
    /// The sentence an operator reads (`RECOVERY_BLOCKER_TEXT`).
    pub fn text(self) -> &'static str {
        match self {
            Self::Terminal => {
                "The run has ended. Resume only continues a run that has not ended; start a new run or a checkpoint attempt."
            }
            Self::NotTerminal => {
                "The run has not ended. Resume it, or cancel it before starting a checkpoint attempt from its history."
            }
            Self::NotFailed => {
                "Only a failed run offers a checkpoint attempt. A completed or cancelled run can start a new run."
            }
            Self::Leased => {
                "Another process is driving this run now. Wait for it to stop, or recover it where it is running."
            }
            Self::ChildRun => "This run belongs to a container step. Recover the top-level run it belongs to instead.",
            Self::CrossPrincipal => {
                "This run was started by a different principal. Only its owner can recover it from its history."
            }
            Self::WorkflowUnpinned => {
                "The run predates pinned workflow versions, so the definition it ran is not stored. Start a new run instead."
            }
            Self::WorkflowMissing => {
                "The workflow version this run used is no longer readable. Start a new run instead."
            }
            Self::WorkflowRevisionMismatch => {
                "The stored workflow definition no longer matches the revision this run recorded, so its history cannot be continued. Start a new run instead."
            }
            Self::GenerationMissing => {
                "The configuration generation this run recorded is not on file, so its history cannot be continued. Start a new run instead."
            }
            Self::ExecutionInputsMissing => {
                "The run's recorded launch inputs are unavailable, so its history cannot be continued. Start a new run instead."
            }
            Self::MissingArtifact => {
                "An artifact this checkpoint reuses is missing from the artifact store. Pick an earlier checkpoint or start a new run."
            }
            Self::NoCheckpoint => "No completed step of this run can be reused. Start a new run instead.",
            Self::EffectUnreviewed => {
                "A step that may have changed the workspace or external systems did not finish. Check what it did, then mark it to run again or abandon the run."
            }
            Self::EffectAbandoned => {
                "An operator abandoned a step this would run again, so it must not run. Record the same review again to finish ending the run, or start a new run."
            }
        }
    }
}

impl RecoveryUnverified {
    /// The sentence an operator reads (`RECOVERY_UNVERIFIED_TEXT`).
    pub fn text(self) -> &'static str {
        match self {
            Self::GenerationRestore => {
                "The configuration generation this run recorded is on file, but whether it still restores (its agents and plugins) is checked only when the run is driven."
            }
            Self::GenerationUnreadable => {
                "The configuration generation this run recorded could not be read here; whether it is usable is checked only when the run is driven."
            }
            Self::ArtifactsUnchecked => {
                "Whether the artifacts this checkpoint reuses still read back was not checked for you; it is checked when the attempt is created."
            }
        }
    }
}

/// The stored definition's revision against `provenance.workflow.revision`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RevisionFact {
    Matches,
    Mismatch,
    /// A run with no provenance: the interpreter does not check one.
    NotRecorded,
    /// Unreadable.
    Unknown,
}

/// The recorded configuration generation's snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GenerationFact {
    Present,
    Missing,
    Unreadable,
    /// A run with no provenance.
    NotRecorded,
}

/// What continuing one run's history needs, as the read path found it.
#[derive(Clone, Debug)]
pub struct RecoveryRunFacts {
    pub state: RunState,
    /// `run.created.workflowStored`.
    pub workflow_stored: bool,
    /// The stored definition for (workflowId, workflowVersion) could be read.
    pub workflow_readable: bool,
    pub revision: RevisionFact,
    pub generation: GenerationFact,
    /// Recorded launch inputs are present (or the run never stored any).
    pub execution_inputs_available: bool,
    /// A live lease on the run is held by someone (not lapsed).
    pub leased: bool,
}

pub struct RecoveryFacts {
    pub run: RecoveryRunFacts,
    /// `run.created`'s recorded principal, when the run recorded one.
    pub creator_principal_id: Option<String>,
    /// The principal asking. Absent for a local operator with no principal model.
    pub principal_id: Option<String>,
    /// The paused ancestors resume would re-drive with this run, nearest first; the last is the run
    /// actually re-driven. Each is checked as the run itself is, because resume drives all of them.
    pub resume_ancestors: Vec<RecoveryRunFacts>,
    /// The runs below the re-driven one that have not ended: resume re-attaches to each of them, so
    /// each is checked too, and an interrupted step in any of them needs review first.
    pub resume_descendants: Vec<RecoveryRunFacts>,
    /// False for an artifact id the store cannot read.
    pub artifact_present: Box<dyn Fn(&str) -> bool>,
    /// The asker may not read artifacts: no artifact ids are reported, nothing is called missing, and
    /// every checkpoint is unverified (`artifacts-unchecked`) rather than blocked.
    pub artifacts_hidden: bool,
    /// The checkpoint the checkpoint-attempt option describes: a step run id, or a node id when
    /// exactly one checkpoint is at that node. Absent: the latest checkpoint that is not blocked.
    pub checkpoint: Option<String>,
    pub current_workflow_version: Option<String>,
    pub current_config_generation: Option<String>,
}

impl RecoveryFacts {
    pub fn new(run: RecoveryRunFacts, artifact_present: Box<dyn Fn(&str) -> bool>) -> Self {
        Self {
            run,
            creator_principal_id: None,
            principal_id: None,
            resume_ancestors: Vec::new(),
            resume_descendants: Vec::new(),
            artifact_present,
            artifacts_hidden: false,
            checkpoint: None,
            current_workflow_version: None,
            current_config_generation: None,
        }
    }
}

/// Node types whose own work stays inside Orrery. A container's effects belong to its child runs,
/// which are assessed as runs. Anything else (an agent, a plugin's custom node, a decision an agent
/// made) can act on the workspace or the outside world.
const INTERNAL_NODES: &[&str] = &[
    "start",
    "end",
    "gate",
    "decision",
    "set",
    "loop",
    "parallel",
    "subworkflow",
];

/// Whether this attempt can have acted outside Orrery, from what the log durably shows. An agent
/// step, or an internal node that asks an agent (a decision), acts only through a turn, and
/// `dispatched` is recorded before each prompt is sent, on the step a pooled session serves. Anything
/// else that is not internal (a plugin's custom node) leaves no such evidence, so it may have acted as
/// soon as it started, unless its executor reported a failure with no effect.
fn may_act_outside(step: &StepRun) -> bool {
    step.dispatched
        || (step.node_type != "agent" && !INTERNAL_NODES.contains(&step.node_type.as_str()) && !step.no_effect)
}

/// The attempt started and may have acted outside Orrery, whatever it reported. The interpreter
/// repeats a failed attempt automatically (its retry budget) only when this is false (#357).
pub fn may_have_acted(step: &StepRun) -> bool {
    step.started_at.is_some() && may_act_outside(step)
}

/// The attempt began, never reported success, was not paused on purpose and can act outside Orrery,
/// so it may have acted and nobody can say whether it did. A skipped or merely scheduled step never
/// ran; a completed one is known done; a parked one asked to be attempted again.
pub fn uncertain_effect(step: &StepRun) -> bool {
    step.started_at.is_some()
        && !matches!(step.status, StepStatus::Completed | StepStatus::Skipped)
        && !step.parked
        && may_act_outside(step)
}

/// A restore's state for a recovery read (#1139): counts, the run log names the files.
fn restore_summary(restore: &StepRunFilesRestore) -> RecoveryStepFilesRestore {
    let ended = match restore {
        StepRunFilesRestore::Started(_) => {
            return RecoveryStepFilesRestore {
                state: RecoveryStepFilesRestoreState::Started,
                restored: 0,
                unconfirmed: 0,
                not_restored: 0,
            };
        }
        StepRunFilesRestore::Ended(ended) => ended,
    };
    let count = |status: FileRestoreStatus| ended.files.iter().filter(|file| file.status == status).count() as i64;
    RecoveryStepFilesRestore {
        state: match ended.outcome {
            FileRestoreOutcome::Restored => RecoveryStepFilesRestoreState::Restored,
            FileRestoreOutcome::Partial => RecoveryStepFilesRestoreState::Partial,
            FileRestoreOutcome::Uncertain => RecoveryStepFilesRestoreState::Uncertain,
            FileRestoreOutcome::Failed | FileRestoreOutcome::Refused => RecoveryStepFilesRestoreState::Failed,
            FileRestoreOutcome::Withdrawn => RecoveryStepFilesRestoreState::Withdrawn,
        },
        restored: count(FileRestoreStatus::Restored),
        unconfirmed: count(FileRestoreStatus::Unconfirmed),
        not_restored: ended.not_restored.len() as i64,
    }
}

/// Why the files of this step attempt cannot be restored now (#1139), or `None` when they can: it kept
/// a checkpoint, it is uncertain (started, never finished, may have acted), nothing ran after it, and
/// no restore of it was ever started. An abandoned step can still be restored.
pub fn file_restore_refusal(state: &RunState, step: &StepRun) -> Option<String> {
    if step.file_checkpoint.is_none() {
        return Some("Claude Code kept no file checkpoint for this step (claudeCode.fileCheckpoints)".to_owned());
    }
    if !uncertain_effect(step) {
        return Some("only an interrupted step that may have acted can have its files restored".to_owned());
    }
    // `slice(indexOf + 1)`: a step the order does not name leaves the whole order after it.
    let after = state
        .step_order
        .iter()
        .position(|id| *id == step.id)
        .map_or(0, |at| at + 1);
    if state
        .step_order
        .iter()
        .skip(after)
        .any(|id| state.steps.get(id).is_some_and(|later| later.started_at.is_some()))
    {
        return Some("the run went on after this step, so restoring its files would undo later work too".to_owned());
    }
    match &step.files_restore {
        None => None,
        Some(StepRunFilesRestore::Started(_)) => {
            Some("a restore of these files was started and its outcome is unknown; check the files yourself".to_owned())
        }
        Some(StepRunFilesRestore::Ended(ended)) => match ended.outcome {
            // Withdrawn at the handoff: Claude Code was never asked, so asking again is safe.
            FileRestoreOutcome::Withdrawn => None,
            FileRestoreOutcome::Restored => Some("these files were already restored".to_owned()),
            outcome => Some(format!(
                "a restore of these files already ran ({outcome}); check the files yourself"
            )),
        },
    }
}

/// Nothing may run this attempt again until an operator reviews it (#357). The interpreter checks this
/// before re-attempting a run's last step; recovery previews block on it.
pub fn needs_effect_review(step: &StepRun) -> bool {
    uncertain_effect(step) && step.effect_review.is_none()
}

fn reviewed_as(step: &StepRun, decision: EffectReviewDecision) -> bool {
    step.effect_review
        .as_ref()
        .is_some_and(|review| review.decision == decision)
}

/// An operator reviewed this attempt and abandoned it: nothing may run it again, whether or not the
/// run's cancellation has landed yet. Only `run-again` clears the review fence.
pub fn effect_abandoned(step: &StepRun) -> bool {
    uncertain_effect(step) && reviewed_as(step, EffectReviewDecision::Abandon)
}

/// What continuing this run's recorded history requires and cannot be confirmed here.
fn pin_checks(member: &RecoveryRunFacts) -> (Vec<RecoveryBlocker>, Vec<RecoveryUnverified>) {
    let mut blockers = Vec::new();
    let mut unverified = Vec::new();
    if member.leased {
        blockers.push(RecoveryBlocker::Leased);
    }
    if !member.execution_inputs_available {
        blockers.push(RecoveryBlocker::ExecutionInputsMissing);
    }
    if member.workflow_stored && !member.workflow_readable {
        blockers.push(RecoveryBlocker::WorkflowMissing);
    }
    if member.revision == RevisionFact::Mismatch {
        blockers.push(RecoveryBlocker::WorkflowRevisionMismatch);
    }
    match member.generation {
        GenerationFact::Missing => blockers.push(RecoveryBlocker::GenerationMissing),
        GenerationFact::Unreadable => unverified.push(RecoveryUnverified::GenerationUnreadable),
        GenerationFact::Present => unverified.push(RecoveryUnverified::GenerationRestore),
        GenerationFact::NotRecorded => {}
    }
    (blockers, unverified)
}

fn readiness_of(blockers: &[RecoveryBlocker], unverified: &[RecoveryUnverified]) -> RecoveryReadiness {
    if !blockers.is_empty() {
        RecoveryReadiness::Blocked
    } else if !unverified.is_empty() {
        RecoveryReadiness::Unverified
    } else {
        RecoveryReadiness::Available
    }
}

fn effect_of(step: &StepRun) -> RecoveryEffect {
    if step.started_at.is_none() || step.status == StepStatus::Skipped {
        return RecoveryEffect::NotStarted;
    }
    if uncertain_effect(step) {
        return if reviewed_as(step, EffectReviewDecision::RunAgain) {
            RecoveryEffect::Reviewed
        } else {
            RecoveryEffect::Uncertain
        };
    }
    // Completed, or parked on purpose: it runs again on top of what it already did.
    if step.status == StepStatus::Completed || (step.parked && may_act_outside(step)) {
        return RecoveryEffect::Repeats;
    }
    RecoveryEffect::Restarts
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Resume, the same run, so an answer it recorded for a step still stands.
    Continue,
    /// A new run or checkpoint attempt, where every request to a person is asked anew.
    Fresh,
}

/// Views of one run's steps.
struct Viewer<'a> {
    facts: &'a RecoveryFacts,
    owner: &'a RunState,
    mode: Mode,
    agent_for: IndexMap<&'a str, &'a str>,
}

impl<'a> Viewer<'a> {
    fn new(facts: &'a RecoveryFacts, owner: &'a RunState, mode: Mode) -> Self {
        let agent_for = owner
            .run
            .provenance
            .iter()
            .flat_map(|provenance| &provenance.selections)
            .map(|selection| (selection.node_id.as_str(), selection.agent.value.as_str()))
            .collect();
        Self {
            facts,
            owner,
            mode,
            agent_for,
        }
    }

    fn view(&self, step: &StepRun, effect: RecoveryEffect) -> RecoveryStep {
        let artifact_ids = match &step.result {
            Some(result) if !self.facts.artifacts_hidden => result.artifact_ids.clone(),
            _ => Vec::new(),
        };
        let asked: Vec<&HumanInputRequest> = self
            .owner
            .human_inputs
            .values()
            .filter(|input| input.step_run_id == step.id)
            .collect();
        // A decision is a prompt only when it asked someone; an expression or agent decision is not.
        let human = step.node_type == "gate" || !asked.is_empty();
        let answered = !asked.is_empty() && asked.iter().all(|input| input.answer.is_some());
        let carried = self.mode == Mode::Continue && human && answered;
        RecoveryStep {
            agent: self
                .agent_for
                .get(step.node_id.as_str())
                .filter(|_| step.node_type == "agent")
                .map(|agent| (*agent).to_owned()),
            review: step.effect_review.as_ref().map(|review| match review.decision {
                EffectReviewDecision::RunAgain => RecoveryStepReview::RunAgain,
                EffectReviewDecision::Abandon => RecoveryStepReview::Abandon,
            }),
            file_checkpoint: step.file_checkpoint.is_some(),
            files_restore: step.files_restore.as_ref().map(restore_summary),
            ..RecoveryStep::new(
                self.owner.run.id.clone(),
                step.id.clone(),
                step.node_id.clone(),
                step.node_type.clone(),
                step.attempt,
                step.status.to_string(),
                effect,
                effect != RecoveryEffect::Reused && human && !carried,
                carried,
                artifact_ids.clone(),
                artifact_ids
                    .into_iter()
                    .filter(|id| !(self.facts.artifact_present)(id))
                    .collect(),
            )
        }
    }
}

pub fn assess_recovery(facts: &RecoveryFacts) -> Result<RecoveryAssessment> {
    let state = &facts.run.state;
    let run = &state.run;
    let steps: Vec<&StepRun> = state.step_order.iter().filter_map(|id| state.steps.get(id)).collect();
    let fresh = Viewer::new(facts, state, Mode::Fresh);
    // Only what still needs a decision; a reviewed step shows its review where it runs again.
    let uncertain = steps
        .iter()
        .filter(|step| needs_effect_review(step))
        .map(|step| fresh.view(step, RecoveryEffect::Uncertain))
        .collect();
    let terminal = matches!(
        run.status,
        RunStatus::Completed | RunStatus::Failed | RunStatus::Cancelled
    );

    // A new run reuses nothing and runs on today's configuration: every step may run again,
    // including the ones whose effects are uncertain here. Listed so that is visible.
    let mut latest: IndexMap<&str, &StepRun> = IndexMap::new();
    for step in &steps {
        latest.insert(&step.node_id, step);
    }
    let resume = resume_option(facts, terminal);
    let new_run = RecoveryOption::new(
        RecoveryKind::NewRun,
        RecoveryReadiness::Available,
        Vec::new(),
        Vec::new(),
        latest.values().map(|step| fresh.view(step, effect_of(step))).collect(),
    );
    let checkpoint_blockers = checkpoint_blockers(facts, terminal);
    let checkpoints = checkpoints(facts, &steps, &fresh, &checkpoint_blockers);
    let checkpoint_option = match select_checkpoint(&checkpoints, facts.checkpoint.as_deref())? {
        Some(selected) => RecoveryOption {
            checkpoint_step_run_id: Some(selected.step_run_id.clone()),
            ..RecoveryOption::new(
                RecoveryKind::CheckpointAttempt,
                selected.readiness,
                selected.blockers.clone(),
                selected.unverified.clone(),
                selected.ran_after.clone(),
            )
        },
        None => RecoveryOption::new(
            RecoveryKind::CheckpointAttempt,
            RecoveryReadiness::Blocked,
            unique(checkpoint_blockers.into_iter().chain([RecoveryBlocker::NoCheckpoint])),
            Vec::new(),
            Vec::new(),
        ),
    };
    Ok(RecoveryAssessment {
        drift: drift(facts),
        ..RecoveryAssessment::new(
            run.id.clone(),
            run.workflow_id.clone(),
            run.workflow_version.clone(),
            run.status.to_string(),
            vec![resume, new_run, checkpoint_option],
            checkpoints,
            uncertain,
        )
    })
}

/// Resume: what the interpreter does (orchestrator resume). It re-drives the topmost paused ancestor,
/// which re-attaches down to this run and every other unfinished run below it, and each run it drives
/// re-attempts its last step when that did not complete. Every run it drives is checked, not only this
/// one: the ancestors from the top down, then the rest below.
fn resume_option(facts: &RecoveryFacts, terminal: bool) -> RecoveryOption {
    let target = facts.resume_ancestors.last().unwrap_or(&facts.run);
    let ancestry = || facts.resume_ancestors.iter().rev().chain([&facts.run]);
    let below = facts
        .resume_descendants
        .iter()
        .filter(|descendant| !ancestry().any(|ancestor| ancestor.state.run.id == descendant.state.run.id));
    let mut blockers = Vec::new();
    let mut unverified = Vec::new();
    let mut runs_again = Vec::new();
    if terminal {
        blockers.push(RecoveryBlocker::Terminal);
    } else {
        for member in ancestry().chain(below) {
            let checks = pin_checks(member);
            blockers.extend(checks.0);
            unverified.extend(checks.1);
            let last = member.state.step_order.last().and_then(|id| member.state.steps.get(id));
            if let Some(last) = last.filter(|last| last.status != StepStatus::Completed) {
                runs_again.push(Viewer::new(facts, &member.state, Mode::Continue).view(last, effect_of(last)));
                if needs_effect_review(last) {
                    blockers.push(RecoveryBlocker::EffectUnreviewed);
                }
                if effect_abandoned(last) {
                    blockers.push(RecoveryBlocker::EffectAbandoned);
                }
            }
        }
    }
    let target = &target.state.run.id;
    RecoveryOption {
        target_run_id: (*target != facts.run.state.run.id).then(|| target.clone()),
        ..RecoveryOption::new(
            RecoveryKind::Resume,
            readiness_of(&blockers, &unverified),
            unique(blockers),
            unique(unverified),
            runs_again,
        )
    }
}

fn checkpoint_blockers(facts: &RecoveryFacts, terminal: bool) -> Vec<RecoveryBlocker> {
    let run = &facts.run.state.run;
    let mut blockers = Vec::new();
    if !terminal {
        blockers.push(RecoveryBlocker::NotTerminal);
    } else if run.status != RunStatus::Failed {
        blockers.push(RecoveryBlocker::NotFailed);
    }
    if run.parent_run_id.as_ref().is_some_and(|parent| !parent.is_empty()) {
        blockers.push(RecoveryBlocker::ChildRun);
    }
    if let (Some(creator), Some(principal)) = (&facts.creator_principal_id, &facts.principal_id)
        && creator != principal
    {
        blockers.push(RecoveryBlocker::CrossPrincipal);
    }
    if !facts.run.workflow_stored {
        blockers.push(RecoveryBlocker::WorkflowUnpinned);
    }
    blockers.extend(pin_checks(&facts.run).0);
    blockers
}

/// Checkpoints: every completed, non-terminal step attempt, in scheduling order. A loop back to an
/// earlier node makes several, one for each point in the history.
fn checkpoints(
    facts: &RecoveryFacts,
    steps: &[&StepRun],
    fresh: &Viewer<'_>,
    run_blockers: &[RecoveryBlocker],
) -> Vec<RecoveryCheckpoint> {
    let mut unverified = pin_checks(&facts.run).1;
    if facts.artifacts_hidden {
        unverified.push(RecoveryUnverified::ArtifactsUnchecked);
    }
    let mut checkpoints = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        if step.status != StepStatus::Completed {
            continue;
        }
        // A terminal step ended the run; nothing follows it.
        if step.result.as_ref().is_some_and(|result| result.outcome.is_some()) {
            continue;
        }
        let (up_to, after) = steps.split_at(index + 1);
        // The latest attempt of each node, in scheduling order.
        let reused: Vec<RecoveryStep> = up_to
            .iter()
            .enumerate()
            .filter(|(at, step)| {
                step.status == StepStatus::Completed
                    && !up_to.iter().skip(at + 1).any(|later| later.node_id == step.node_id)
            })
            .map(|(_, step)| fresh.view(step, RecoveryEffect::Reused))
            .collect();
        let mut blockers = run_blockers.to_vec();
        if reused.iter().any(|step| !step.missing_artifact_ids.is_empty()) {
            blockers.push(RecoveryBlocker::MissingArtifact);
        }
        // The attempt runs again what ran after this point; anything there that may have acted needs
        // its review first.
        if after.iter().any(|step| needs_effect_review(step)) {
            blockers.push(RecoveryBlocker::EffectUnreviewed);
        }
        if after.iter().any(|step| effect_abandoned(step)) {
            blockers.push(RecoveryBlocker::EffectAbandoned);
        }
        checkpoints.push(RecoveryCheckpoint {
            step_run_id: step.id.clone(),
            node_id: step.node_id.clone(),
            attempt: step.attempt,
            readiness: readiness_of(&blockers, &unverified),
            blockers: unique(blockers),
            unverified: unique(unverified.iter().copied()),
            reused,
            ran_after: after.iter().map(|step| fresh.view(step, effect_of(step))).collect(),
        });
    }
    checkpoints
}

fn drift(facts: &RecoveryFacts) -> Option<RecoveryAssessmentDrift> {
    let run = &facts.run.state.run;
    let recorded = run.provenance.as_ref().map(|provenance| &provenance.config_generation);
    let version = facts
        .current_workflow_version
        .as_ref()
        .filter(|current| **current != run.workflow_version);
    let config = facts
        .current_config_generation
        .as_ref()
        .zip(recorded)
        .filter(|(current, recorded)| current != recorded);
    if version.is_none() && config.is_none() {
        return None;
    }
    Some(RecoveryAssessmentDrift {
        current_workflow_version: version.cloned(),
        current_config_generation: config.map(|(current, _)| current.clone()),
        recorded_config_generation: config.map(|(_, recorded)| recorded.clone()),
    })
}

/// The checkpoint a caller named, by step run id or by a node id that names exactly one; without a
/// name, the latest one that is not blocked (else the latest). A node id that names several is refused
/// with their step run ids, because after a loop a node id is not a point in history.
fn select_checkpoint<'a>(
    checkpoints: &'a [RecoveryCheckpoint],
    name: Option<&str>,
) -> Result<Option<&'a RecoveryCheckpoint>> {
    let Some(name) = name else {
        return Ok(checkpoints
            .iter()
            .rev()
            .find(|checkpoint| checkpoint.readiness != RecoveryReadiness::Blocked)
            .or(checkpoints.last()));
    };
    if let Some(exact) = checkpoints.iter().find(|checkpoint| checkpoint.step_run_id == name) {
        return Ok(Some(exact));
    }
    let at_node: Vec<&RecoveryCheckpoint> = checkpoints
        .iter()
        .filter(|checkpoint| checkpoint.node_id == name)
        .collect();
    match at_node.as_slice() {
        [only] => Ok(Some(only)),
        [] => Err(OrreryError::new(
            "CONFIG_INVALID",
            format!("this run has no completed step '{name}' to recover from"),
        )),
        several => Err(OrreryError::new(
            "CONFIG_INVALID",
            format!(
                "'{name}' completed more than once in this run; name one step run instead: {}",
                several
                    .iter()
                    .map(|checkpoint| format!("{} (attempt {})", checkpoint.step_run_id, checkpoint.attempt))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )
        .with_details(json!({
            "checkpoints": several.iter().map(|checkpoint| &checkpoint.step_run_id).collect::<Vec<_>>(),
        }))),
    }
}

fn unique<T: PartialEq>(items: impl IntoIterator<Item = T>) -> Vec<T> {
    let mut unique = Vec::new();
    for item in items {
        if !unique.contains(&item) {
            unique.push(item);
        }
    }
    unique
}
