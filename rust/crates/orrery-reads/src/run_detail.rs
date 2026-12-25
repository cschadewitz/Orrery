//! One run's head and its step and artifact index, for the mobile read facade (#472): `runHead` and
//! `runDetailIndex` of packages/daemon/src/operator-read-model.ts.

#[cfg(test)]
#[path = "run_detail_test.rs"]
mod tests;

use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::Result;
use orrery_js::number::MAX_SAFE_INTEGER;
use orrery_js::string::locale_compare;
use orrery_model::{OrreryEventPayload as Payload, OrreryEventType, StepStatus};
use orrery_protocol::DisplayStatus;
use orrery_protocol::status::display_status_for_step;
use orrery_store::{EventRange, EventStore};

/// A run's last event, as its position and time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunHead {
    pub observed_seq: i64,
    pub updated_at: String,
}

/// One step of a run, as identity, status and time: nothing a step read, said or failed with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunStepIndexRow {
    pub step_run_id: String,
    pub node_id: String,
    pub status: DisplayStatus,
    pub updated_at: String,
}

/// One artifact a run recorded, as a reference: never its name, its path or its body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunArtifactIndexRow {
    pub artifact_id: String,
    pub step_run_id: String,
    pub media_type: String,
    pub version: i64,
    pub content_hash: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunDetailIndex {
    /// The run's last event when the index was read.
    pub head: RunHead,
    /// In the order the steps were scheduled. The most recently changed, when there are too many.
    pub steps: Vec<RunStepIndexRow>,
    pub steps_truncated: bool,
    /// In the order they were recorded. The latest, when there are too many.
    pub artifacts: Vec<RunArtifactIndexRow>,
    pub artifacts_truncated: bool,
}

/// A run's last event, as its position and time. `None` for a run with no log.
pub async fn run_head(events: &dyn EventStore, run_id: &str) -> Result<Option<RunHead>> {
    let newest = EventRange {
        before: Some(MAX_SAFE_INTEGER),
        limit: Some(1),
        ..EventRange::default()
    };
    let last = events.read_range(run_id, newest).await?.into_iter().next();
    Ok(last.map(|last| RunHead {
        observed_seq: last.seq,
        updated_at: last.at,
    }))
}

const STEP_INDEX_TYPES: [OrreryEventType; 8] = [
    OrreryEventType::StepScheduled,
    OrreryEventType::StepStarted,
    OrreryEventType::StepWaiting,
    OrreryEventType::StepCompleted,
    OrreryEventType::StepFailed,
    OrreryEventType::StepCancelled,
    OrreryEventType::StepSkipped,
    OrreryEventType::ArtifactRecorded,
];

struct Step {
    node_id: String,
    status: StepStatus,
    waiting_on: Option<String>,
    updated_at: String,
}

/// The step and artifact index of one run for the mobile read facade (#472): at most `limit` of
/// each, folded from bounded store pages of the step lifecycle and `artifact.recorded` events up
/// to the run's last event at the time of the call. It copies identifiers, a media type and
/// times, and folds each step's status with the protocol's one mapping. A step's inputs, result,
/// error, waiting detail and skip reason, and an artifact's name, kind, path and data, are never
/// read into it.
pub async fn run_detail_index(events: &dyn EventStore, run_id: &str, limit: usize) -> Result<Option<RunDetailIndex>> {
    let Some(head) = run_head(events, run_id).await? else {
        return Ok(None);
    };
    let observed = head.observed_seq;
    let mut steps: IndexMap<String, Step> = IndexMap::new();
    let mut artifacts: Vec<RunArtifactIndexRow> = Vec::new();
    let mut artifacts_truncated = false;
    let mut after = -1;
    loop {
        let range = EventRange {
            after: Some(after),
            limit: Some(100),
            types: Some(STEP_INDEX_TYPES.iter().map(|kind| kind.as_str().to_owned()).collect()),
            matches: Some(Rc::new(move |event| Ok(event.seq <= observed))),
            ..EventRange::default()
        };
        let page = events.read_range(run_id, range).await?;
        let Some(last) = page.last() else { break };
        after = last.seq;
        for event in page {
            let (step_run_id, status, waiting_on) = match event.payload {
                Payload::ArtifactRecorded(recorded) => {
                    let artifact = recorded.artifact;
                    artifacts.push(RunArtifactIndexRow {
                        artifact_id: artifact.id,
                        step_run_id: recorded.step_run_id,
                        media_type: artifact.media_type,
                        version: artifact.version,
                        content_hash: Some(artifact.content_hash),
                    });
                    if artifacts.len() > limit {
                        artifacts.remove(0);
                        artifacts_truncated = true;
                    }
                    continue;
                }
                Payload::StepScheduled(step) => {
                    let scheduled = Step {
                        node_id: step.node_id,
                        status: StepStatus::Scheduled,
                        waiting_on: None,
                        updated_at: event.at,
                    };
                    steps.insert(step.step_run_id, scheduled);
                    continue;
                }
                Payload::StepStarted(step) => (step.step_run_id, StepStatus::Running, None),
                Payload::StepWaiting(step) => (step.step_run_id, StepStatus::Waiting, Some(step.on)),
                Payload::StepCompleted(step) => (step.step_run_id, StepStatus::Completed, None),
                Payload::StepFailed(step) => (step.step_run_id, StepStatus::Failed, None),
                Payload::StepCancelled(step) => (step.step_run_id, StepStatus::Cancelled, None),
                Payload::StepSkipped(step) => (step.step_run_id, StepStatus::Skipped, None),
                _ => continue,
            };
            if let Some(step) = steps.get_mut(&step_run_id) {
                step.status = status;
                step.waiting_on = waiting_on;
                step.updated_at = event.at;
            }
        }
    }
    let mut kept: Vec<(usize, (String, Step))> = steps.into_iter().enumerate().collect();
    let steps_truncated = kept.len() > limit;
    if steps_truncated {
        kept.sort_by(|(a_order, (_, a)), (b_order, (_, b))| {
            locale_compare(&b.updated_at, &a.updated_at).then(b_order.cmp(a_order))
        });
        kept.truncate(limit);
        kept.sort_by_key(|(order, _)| *order);
    }
    let steps = kept
        .into_iter()
        .map(|(_, (step_run_id, step))| RunStepIndexRow {
            step_run_id,
            node_id: step.node_id,
            status: display_status_for_step(step.status, step.waiting_on.as_deref()),
            updated_at: step.updated_at,
        })
        .collect();
    Ok(Some(RunDetailIndex {
        head,
        steps,
        steps_truncated,
        artifacts,
        artifacts_truncated,
    }))
}
