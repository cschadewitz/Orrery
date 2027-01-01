//! The lifecycle bus (#1932, experimental flag `hooks`; docs/hooks.md): turning the events one record
//! yields into deliveries, each with its cursor and checked against its schema.
//!
//! Shared by the live bus and by replay, so both number and check events the same way: an event's
//! `index` is its place among everything the record yielded, so a refused event leaves a hole in
//! the numbering rather than shifting the cursors of the events after it.

use orrery_core::hooks::HookEventName;

use super::cursor::{LifecycleCursor, LifecycleDelivery, LifecycleSourceKind};
use super::event::{LifecycleEvent, check_lifecycle_event};

/// An event a record yielded that is not a valid version 1 lifecycle event, and so was not delivered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleRefusal {
    pub cursor: LifecycleCursor,
    pub name: HookEventName,
}

pub fn record_deliveries(
    source: LifecycleSourceKind,
    key: &str,
    seq: i64,
    events: Vec<LifecycleEvent>,
    refused: &mut dyn FnMut(LifecycleRefusal),
) -> Vec<LifecycleDelivery> {
    let mut out = Vec::with_capacity(events.len());
    for (index, candidate) in (0i64..).zip(events) {
        let cursor = LifecycleCursor {
            source,
            key: key.to_owned(),
            seq,
            index,
        };
        let name = candidate.name;
        match check_lifecycle_event(candidate) {
            Some(event) => out.push(LifecycleDelivery { cursor, event }),
            None => refused(LifecycleRefusal { cursor, name }),
        }
    }
    out
}
