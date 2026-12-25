//! The checks of a hook's records that more than one module here needs.

use orrery_model::LIFECYCLE_EVENT_SCHEMAS;

use crate::lifecycle::LifecycleEvent;

/// `LIFECYCLE_EVENT_SCHEMAS[name].safeParse(event).success`.
pub(crate) fn lifecycle_event_fits(event: &LifecycleEvent) -> bool {
    LIFECYCLE_EVENT_SCHEMAS
        .get(event.name.as_str())
        .is_some_and(|schema| schema.accepts(&event.to_json()))
}
