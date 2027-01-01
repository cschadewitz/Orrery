//! Generated from packages/core/src/events/reduce.ts by rust/schema-export. Do not edit.

/// The only event types that can move a field of RunSummary. Listings project a
/// run from these alone, so they never touch the `agent.update` bulk of a log.
/// Keep in sync with reduceRunSummary (and with applyEvent, which it mirrors).
pub const RUN_SUMMARY_EVENT_TYPES: &[&str] = &[
    "run.created",
    "run.started",
    "run.paused",
    "run.resumed",
    "run.completed",
    "run.failed",
    "run.cancelled",
    "step.waiting",
    "step.completed",
    "step.failed",
];
