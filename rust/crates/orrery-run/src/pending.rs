//! What this crate calls in the crates below it that is not ported yet. Each function goes away
//! when its owner's version is there, under the name in its `todo!`.

use orrery_base::{OrreryError, Result};
use orrery_store::ExecutionStore;

use crate::model::OrreryEvent;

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
