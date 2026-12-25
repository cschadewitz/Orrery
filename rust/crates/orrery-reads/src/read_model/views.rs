//! The display shapes that need no store.

use std::collections::HashSet;

use orrery_model::{
    Artifact, ErrorInfo, OrreryEvent, OrreryEventPayload as Payload, RunState, WorkItem, WorkflowDefinition,
};
use orrery_protocol::generated::runs::RunTraversalViewViaEdge;
use orrery_protocol::{ArtifactView, RunTraversalView, ViewError, WorkItemView, display_status_for_step};

use super::facts::filled;

pub(super) fn view_error(error: &ErrorInfo) -> ViewError {
    ViewError {
        code: error.code.clone(),
        message: error.message.clone(),
    }
}

pub(super) fn artifact_view(artifact: &Artifact) -> ArtifactView {
    ArtifactView {
        id: artifact.id.clone(),
        kind: artifact.kind.clone(),
        name: artifact.name.clone(),
        version: artifact.version,
        media_type: artifact.media_type.clone(),
        size: artifact.size,
        path: filled(artifact.path.as_ref()),
        created_at: artifact.created_at.clone(),
        produced_by_step_run_id: filled(artifact.produced_by.step_run_id.as_ref()),
        content_hash: Some(artifact.content_hash.clone()),
    }
}

pub(super) fn work_item_view(item: &WorkItem) -> WorkItemView {
    WorkItemView {
        id: item.id.clone(),
        slug: item.slug.clone(),
        title: item.title.clone(),
        status: item.status.as_str().to_owned(),
    }
}

/// The step run a log entry is about, when it is about one. Every step-scoped event carries
/// `stepRunId` in its payload and no run-scoped event does, so this is the whole of the
/// `runs.events` step filter - and a run-level event matching nothing is the right answer,
/// not an omission.
pub(crate) fn step_run_id_of(event: &OrreryEvent) -> Option<&str> {
    Some(match &event.payload {
        Payload::StepScheduled(event) => &event.step_run_id,
        Payload::StepStarted(event) => &event.step_run_id,
        Payload::StepInputs(event) => &event.step_run_id,
        Payload::StepWaiting(event) => &event.step_run_id,
        Payload::StepCompleted(event) => &event.step_run_id,
        Payload::StepFailed(event) => &event.step_run_id,
        Payload::StepCancelled(event) => &event.step_run_id,
        Payload::StepSkipped(event) => &event.step_run_id,
        Payload::StepFilesRestoreStarted(event) => &event.step_run_id,
        Payload::StepFilesRestored(event) => &event.step_run_id,
        Payload::StepEffectReviewed(event) => &event.step_run_id,
        Payload::AgentSessionOpened(event) => &event.step_run_id,
        Payload::AgentTurnStarted(event) => &event.step_run_id,
        Payload::AgentUpdate(event) => &event.step_run_id,
        Payload::AgentFileObserved(event) => &event.step_run_id,
        Payload::AgentSessionControlled(event) => &event.step_run_id,
        Payload::AgentMemoryMarked(event) => &event.step_run_id,
        Payload::AgentPeerDelivered(event) => &event.step_run_id,
        Payload::AgentPermission(event) => &event.step_run_id,
        Payload::AgentFsAuthorized(event) => &event.step_run_id,
        Payload::AgentFsCompleted(event) => &event.step_run_id,
        Payload::AgentTurnCompleted(event) => &event.step_run_id,
        Payload::AgentSessionClosed(event) => &event.step_run_id,
        Payload::ArtifactRecorded(event) => &event.step_run_id,
        Payload::ArtifactRejected(event) => &event.step_run_id,
        Payload::PlanSignalsRejected(event) => &event.step_run_id,
        Payload::DecisionResolved(event) => &event.step_run_id,
        Payload::LoopIteration(event) => &event.step_run_id,
        Payload::ChildSpawned(event) => &event.step_run_id,
        Payload::ChildFinished(event) => &event.step_run_id,
        Payload::BranchSkipped(event) => &event.step_run_id,
        Payload::HumanRequested(event) => &event.step_run_id,
        Payload::HumanAnswered(event) => &event.step_run_id,
        Payload::HookRan(event) => return event.step_run_id.as_deref(),
        Payload::RunCreated(_)
        | Payload::RunStarted(_)
        | Payload::RunPaused(_)
        | Payload::RunResumed(_)
        | Payload::RunCompleted(_)
        | Payload::RunFailed(_)
        | Payload::RunCancelled(_)
        | Payload::VarsSet(_)
        | Payload::ContinuationRecorded(_)
        | Payload::RevisionRecorded(_) => return None,
    })
}

/// Milliseconds between two times, never negative (clocks and ordering both drift).
pub(super) fn elapsed(from: Option<&str>, to: Option<i64>) -> Option<i64> {
    let start = orrery_js::date::parse(from?)?;
    Some((to? - start).max(0))
}

/// The path a run took through its workflow, in the order it took it: one entry per step run,
/// which is one per *attempt*, so a retried node appears as many times as it was tried.
///
/// `viaEdge` is the whole reason this exists beside `steps`. A step run records which node it
/// was, never which edge brought the run to it, so the edge has to be recovered by putting
/// the log beside the definition - the pair (previous node visited, this node) looked up in
/// the definition's edges. Where that pair is not an edge there is no edge to name: a retry
/// of the same node, a run resumed into the middle of a graph, a definition this daemon no
/// longer has. In all three the field is absent rather than guessed, because an overlay that
/// drew an edge nobody authored would be worse than one that drew none.
///
/// A node visited twice by two different edges is two entries with two `viaEdge`s, which is
/// the `ai-sdlc` review-to-build loop: `bump-build` is entered from `await-deps` the first
/// time and from `tests-passed` afterwards.
pub(super) fn traversal_view(state: &RunState, def: Option<&WorkflowDefinition>) -> Vec<RunTraversalView> {
    let edges: HashSet<(&str, &str)> = def
        .iter()
        .flat_map(|def| &def.edges)
        .map(|edge| (&*edge.from, &*edge.to))
        .collect();
    let mut previous: Option<&str> = None;
    let mut out = Vec::new();
    for step in state.step_order.iter().filter_map(|id| state.steps.get(id)) {
        let via = previous.filter(|previous| edges.contains(&(previous, &step.node_id)));
        out.push(RunTraversalView {
            node_id: step.node_id.clone(),
            step_run_id: step.id.clone(),
            attempt: step.attempt,
            status: display_status_for_step(step.status, step.waiting_on.as_deref()),
            started_at: step.started_at.clone(),
            ended_at: step.completed_at.clone(),
            via_edge: via.map(|from| RunTraversalViewViaEdge {
                from: from.to_owned(),
                to: step.node_id.clone(),
            }),
            child_run_ids: (!step.child_run_ids.is_empty()).then(|| step.child_run_ids.clone()),
        });
        previous = Some(&step.node_id);
    }
    out
}
