//! What packages/core/src/model/run.ts says about runs beyond their types.

use crate::{GateOption, RunOutcome, RunState, RunStatus};

/// The one place a bare string becomes an option. Before v0.4.0 options *were* strings, in the event
/// log and in every caller, and a string answer was compared against them, so a string reads as an
/// option that is its own id and its own label, which makes every answer ever recorded still match.
///
/// The gate option schema applies this on read (an old `human.requested` line, an old `RunState`
/// snapshot); emitters apply it on write, so nothing written from here on holds a bare string.
pub fn to_gate_option(option: &str) -> GateOption {
    GateOption::new(option.to_owned(), option.to_owned())
}

/// The one definition of "this run delivered what was asked of it". Every container join, the
/// program-level work-item projection and the CLI exit code agree on it, so changing how e.g.
/// `cancelled` counts is a one-line change.
pub fn outcome_succeeded(status: Option<RunStatus>, outcome: Option<RunOutcome>) -> bool {
    status == Some(RunStatus::Completed) && outcome == Some(RunOutcome::Success)
}

/// `outcome_succeeded` for a whole run state, the usual caller.
pub fn succeeded(state: &RunState) -> bool {
    outcome_succeeded(Some(state.run.status), state.run.outcome)
}
