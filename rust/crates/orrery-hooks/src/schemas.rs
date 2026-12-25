//! Checks and conversions that wait for the schema runtime (SCHEMA) and the store's types (STORE).

use orrery_base::{OrreryError, Result};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::lifecycle::LifecycleEvent;

/// A stored record as its generated type. The store still hands out stand-ins that hold JSON
/// (`orrery_store::pending`); once it hands out the generated types this goes.
pub(crate) fn typed<T: DeserializeOwned>(record: &impl Serialize) -> Result<T> {
    orrery_js::json::from_value(orrery_js::json::to_value(record)).map_err(OrreryError::foreign)
}

/// `LIFECYCLE_EVENT_SCHEMAS[name].safeParse(event).success`. Until the schemas can be run this
/// checks that the event reads as its generated type, which does not check bounds and formats.
pub(crate) fn lifecycle_event_fits(event: &LifecycleEvent) -> bool {
    typed::<orrery_model::LifecycleEvent>(&event.to_json()).is_ok()
}
