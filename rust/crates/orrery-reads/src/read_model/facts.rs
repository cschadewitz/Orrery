//! What a run's log says about it, folded for a row.

use std::collections::HashMap;

use orrery_base::Result;
use orrery_core::events::{RUN_SUMMARY_EVENT_TYPES, reduce_run_summary, run_summary};
use orrery_model::{
    ErrorInfo, OrreryEvent, OrreryEventPayload as Payload, OrreryEventType, RunState, RunSummary, StepStatus,
};
use orrery_protocol::RunProgressView;

/// The events a listing needs: a summary's, the one that says which agent worked the run, and
/// the step transitions its progress counts come from (#340). Agent output, the bulk of a log,
/// is still not read.
pub const LIST_EVENT_TYPES: [OrreryEventType; RUN_SUMMARY_EVENT_TYPES.len() + 5] = {
    let mut types = [OrreryEventType::AgentSessionOpened; RUN_SUMMARY_EVENT_TYPES.len() + 5];
    let mut i = 0;
    while i < RUN_SUMMARY_EVENT_TYPES.len() {
        types[i] = RUN_SUMMARY_EVENT_TYPES[i];
        i += 1;
    }
    types[i + 1] = OrreryEventType::StepScheduled;
    types[i + 2] = OrreryEventType::StepStarted;
    types[i + 3] = OrreryEventType::StepCancelled;
    types[i + 4] = OrreryEventType::StepSkipped;
    types
};

/// Where one step attempt stands.
#[derive(Clone, Copy)]
enum Progress {
    Active,
    Waiting,
    Completed,
    Failed,
    Skipped,
}

/// The step an event moves, and where it puts it.
fn transition(payload: &Payload) -> Option<(&str, Progress)> {
    Some(match payload {
        Payload::StepScheduled(step) => (&step.step_run_id, Progress::Active),
        Payload::StepStarted(step) => (&step.step_run_id, Progress::Active),
        Payload::StepWaiting(step) => (&step.step_run_id, Progress::Waiting),
        Payload::StepCompleted(step) => (&step.step_run_id, Progress::Completed),
        Payload::StepFailed(step) => (&step.step_run_id, Progress::Failed),
        Payload::StepCancelled(step) => (&step.step_run_id, Progress::Skipped),
        Payload::StepSkipped(step) => (&step.step_run_id, Progress::Skipped),
        _ => return None,
    })
}

/// The same from a projected step's status.
fn standing(status: StepStatus) -> Progress {
    match status {
        StepStatus::Scheduled | StepStatus::Running => Progress::Active,
        StepStatus::Waiting => Progress::Waiting,
        StepStatus::Completed => Progress::Completed,
        StepStatus::Failed => Progress::Failed,
        StepStatus::Cancelled | StepStatus::Skipped => Progress::Skipped,
    }
}

fn progress_of(steps: impl Iterator<Item = Progress>) -> RunProgressView {
    let mut progress = RunProgressView {
        attempts: 0,
        completed: 0,
        failed: 0,
        active: 0,
        waiting: 0,
        skipped: 0,
    };
    for step in steps {
        progress.attempts += 1;
        *match step {
            Progress::Active => &mut progress.active,
            Progress::Waiting => &mut progress.waiting,
            Progress::Completed => &mut progress.completed,
            Progress::Failed => &mut progress.failed,
            Progress::Skipped => &mut progress.skipped,
        } += 1;
    }
    progress
}

/// What the run is parked on right now, as the last unresolved `step.waiting` recorded it.
#[derive(Clone, Debug)]
pub struct WaitFacts {
    pub on: String,
    pub detail: Option<String>,
    pub at: String,
}

/// Everything a `RunSummaryView` needs that is not a name or a clock.
#[derive(Clone, Debug)]
pub struct RunFacts {
    pub summary: RunSummary,
    pub wait: Option<WaitFacts>,
    pub agent_id: Option<String>,
    pub error: Option<ErrorInfo>,
    /// Step attempts by where they stand, in scheduling order.
    pub progress: RunProgressView,
}

impl RunFacts {
    pub fn waiting_on(&self) -> Option<&str> {
        self.wait.as_ref().map(|wait| &*wait.on)
    }
}

/// `value` when it says something: what `...(value ? { value } : {})` sends.
pub fn filled(value: Option<&String>) -> Option<String> {
    value.filter(|text| !text.is_empty()).cloned()
}

/// Fold a run's listing events into the facts a row needs. `reduce_run_summary` owns the
/// status; this adds what a summary does not carry - the open wait, the agent, the error -
/// from the same events, so a listing still costs one filtered pass over each log.
pub fn run_facts(events: &[OrreryEvent]) -> Result<RunFacts> {
    let summary = reduce_run_summary(events)?;
    let steps: HashMap<&str, Progress> = events.iter().filter_map(|event| transition(&event.payload)).collect();
    let mut facts = RunFacts {
        summary,
        wait: None,
        agent_id: None,
        error: None,
        progress: progress_of(steps.into_values()),
    };
    for event in events {
        match &event.payload {
            Payload::StepWaiting(step) => {
                facts.wait = Some(WaitFacts {
                    on: step.on.clone(),
                    detail: filled(step.detail.as_ref()),
                    at: event.at.clone(),
                });
            }
            // `reduce_run_summary` leaves `waiting` on any step settling; stay in step with it.
            Payload::StepCompleted(_)
            | Payload::StepFailed(_)
            | Payload::RunCompleted(_)
            | Payload::RunCancelled(_) => facts.wait = None,
            Payload::RunFailed(run) => {
                facts.wait = None;
                facts.error = Some(run.error.clone());
            }
            Payload::AgentSessionOpened(session) => facts.agent_id = Some(session.agent_id.clone()),
            _ => {}
        }
    }
    Ok(facts)
}

/// The same facts from a full projection, for `runs.get`, which has already reduced the log.
/// `agent_of` names the agent that worked a step.
pub fn facts_from_state<'a>(state: &RunState, agent_of: impl Fn(&str) -> Option<&'a str>) -> RunFacts {
    let steps = || state.step_order.iter().filter_map(|id| state.steps.get(id));
    let mut facts = RunFacts {
        summary: run_summary(state),
        wait: None,
        agent_id: None,
        error: state.run.error.clone(),
        progress: progress_of(steps().map(|step| standing(step.status))),
    };
    for step in steps() {
        if step.status == StepStatus::Waiting
            && let Some(on) = filled(step.waiting_on.as_ref())
        {
            facts.wait = Some(WaitFacts {
                on,
                detail: filled(step.waiting_detail.as_ref()),
                at: step.started_at.as_ref().unwrap_or(&step.scheduled_at).clone(),
            });
        }
        if let Some(agent_id) = agent_of(&step.id).filter(|id| !id.is_empty()) {
            facts.agent_id = Some(agent_id.to_owned());
        }
    }
    facts
}
