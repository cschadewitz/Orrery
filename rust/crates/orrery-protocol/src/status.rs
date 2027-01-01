//! The eight statuses a client renders, and the one mapping onto them.
//!
//! The engine has three vocabularies (`RunStatus`, `RunOutcome` and `StepStatus`) and the design
//! system has one. A client must never fold those vocabularies itself, or two screens end up
//! disagreeing about what a finished-but-failed run is called, so the fold happens here, once.

use orrery_model::{RunOutcome, RunStatus, StepStatus};

pub use crate::generated::status::*;

/// What a parked step is parked on, as the engine records it in `step.waiting.on`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitKind {
    Human,
    Dependency,
    /// The run is working: an agent's turn or a child run.
    Work,
}

/// `agent-slot` (#873) is a step queued for a configured session cap: blocked, like a dependency,
/// because nothing is running for it and a cap somebody set is why.
pub fn wait_kind(on: Option<&str>) -> WaitKind {
    match on {
        Some("human-input") => WaitKind::Human,
        Some("dependencies" | "plan" | "agent-slot") => WaitKind::Dependency,
        _ => WaitKind::Work,
    }
}

fn waiting(on: Option<&str>) -> DisplayStatus {
    match wait_kind(on) {
        WaitKind::Human => DisplayStatus::Waiting,
        WaitKind::Dependency => DisplayStatus::Blocked,
        WaitKind::Work => DisplayStatus::Running,
    }
}

/// What the display status of a run depends on beyond its own status and outcome.
#[derive(Clone, Copy, Debug, Default)]
pub struct RunDisplayContext<'a> {
    /// `step.waiting.on` of the step the run is parked on, when it is parked on one.
    pub waiting_on: Option<&'a str>,
    /// True when the run claims to be executing but no live lease backs that claim: the process
    /// driving it is gone. Such a run is `stale`: it is not running, nothing failed, and nobody is
    /// being asked.
    pub lease_lapsed: bool,
}

/// Fold one run's engine state into the status a client shows.
///
/// `held` is never produced here. It is the plan surface's word for an item restrained by risk
/// appetite, which is a property of a work item, not of a run.
pub fn display_status_for_run(
    status: RunStatus,
    outcome: Option<RunOutcome>,
    context: RunDisplayContext<'_>,
) -> DisplayStatus {
    let unless_stale = |status| {
        if context.lease_lapsed {
            DisplayStatus::Stale
        } else {
            status
        }
    };
    match status {
        // A workflow may end deliberately in failure.
        RunStatus::Completed => match outcome {
            Some(RunOutcome::Failure) => DisplayStatus::Failed,
            Some(RunOutcome::Cancelled) => DisplayStatus::Cancelled,
            Some(RunOutcome::Success) | None => DisplayStatus::Succeeded,
        },
        RunStatus::Failed => DisplayStatus::Failed,
        RunStatus::Cancelled => DisplayStatus::Cancelled,
        // The engine only parks a whole run for a human answer.
        RunStatus::Paused => DisplayStatus::Waiting,
        RunStatus::Created => unless_stale(DisplayStatus::Blocked),
        RunStatus::Running => unless_stale(DisplayStatus::Running),
        RunStatus::Waiting => unless_stale(waiting(context.waiting_on)),
    }
}

/// The same fold for one step run. `skipped` is `cancelled`: the run chose not to take that branch,
/// which is not a fault. A step that completed is `succeeded` even when it ends the run in failure.
pub fn display_status_for_step(status: StepStatus, waiting_on: Option<&str>) -> DisplayStatus {
    match status {
        StepStatus::Scheduled => DisplayStatus::Blocked,
        StepStatus::Running => DisplayStatus::Running,
        StepStatus::Completed => DisplayStatus::Succeeded,
        StepStatus::Failed => DisplayStatus::Failed,
        StepStatus::Cancelled | StepStatus::Skipped => DisplayStatus::Cancelled,
        StepStatus::Waiting => waiting(waiting_on),
    }
}
