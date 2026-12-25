//! The checks and conversions of a hook's records that more than one module here needs.

use orrery_base::{OrreryError, Result};
use orrery_model::LIFECYCLE_EVENT_SCHEMAS;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::lifecycle::LifecycleEvent;

/// A stored record as its generated type. The store still hands out stand-ins that hold JSON
/// (`orrery_store::pending`); once it hands out the generated types this goes.
pub(crate) fn typed<T: DeserializeOwned>(record: &impl Serialize) -> Result<T> {
    orrery_js::json::from_value(orrery_js::json::to_value(record)).map_err(OrreryError::foreign)
}

/// `LIFECYCLE_EVENT_SCHEMAS[name].safeParse(event).success`.
pub(crate) fn lifecycle_event_fits(event: &LifecycleEvent) -> bool {
    LIFECYCLE_EVENT_SCHEMAS
        .get(event.name.as_str())
        .is_some_and(|schema| schema.accepts(&event.to_json()))
}
