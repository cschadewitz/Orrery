//! What this crate calls in the crates below it that is not ported yet. Each function goes away
//! when its owner's version is there, under the name in its `todo!`.

use orrery_base::{OrreryError, Result};
use orrery_store::ExecutionStore;

use crate::model::{OrreryEvent, RunState, StepRun};

/// `orrery_store::execution_events`: the events with their authoritative payloads.
pub(crate) async fn execution_events(
    _events: &[OrreryEvent],
    _execution: &dyn ExecutionStore,
) -> Result<Vec<OrreryEvent>> {
    todo!("STORE: executionEvents")
}

/// `orrery_store::unavailable`.
pub(crate) fn unavailable() -> OrreryError {
    todo!("STORE: unavailable")
}

/// `orrery_core::events::reduce_run`.
pub(crate) fn reduce_run(_events: &[OrreryEvent]) -> Result<RunState> {
    todo!("CORE: reduceRun")
}

/// `orrery_core::events::apply_event`.
pub(crate) fn apply_event(_state: &mut RunState, _event: &OrreryEvent) -> Result<()> {
    todo!("CORE: applyEvent")
}

/// `orrery_core::events::latest_step_for_node`.
pub(crate) fn latest_step_for_node<'a>(state: &'a RunState, node_id: &str) -> Option<&'a StepRun> {
    let steps = state.step_order.iter().rev().filter_map(|id| state.steps.get(id));
    steps.into_iter().find(|step| step.node_id == node_id)
}
