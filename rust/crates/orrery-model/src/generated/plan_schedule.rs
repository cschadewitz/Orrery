//! Generated from packages/core/src/plan/schedule.ts by rust/schema-export. Do not edit.

/// Share of an upstream estimate that elapses before a stage-level dependent (`other@spec`)
/// can start. Such edges exist to let work overlap, so the critical path charges them half
/// the upstream weight instead of all of it; a plain edge waits for the whole item.
pub const STAGE_EDGE_LAG: f64 = 0.5;

/// Share of a dependent's own estimate that runs before a later required phase
/// (`other#build`). The dependent starts alongside the upstream item and only that phase
/// waits for it, so the critical path overlaps this much of the dependent with the upstream.
/// The schedule does not know where the phase sits in the dependent's workflow, so this is
/// a heuristic like `STAGE_EDGE_LAG`.
pub const LATER_PHASE_LEAD: f64 = 0.5;

/// Share of an estimate the critical path still charges for an item that is already
/// underway (in progress, or dispatched per `ScheduleInput.running`). The schedule has no
/// per-item measure of elapsed work, so a started item counts as half done.
pub const IN_PROGRESS_REMAINING: f64 = 0.5;
