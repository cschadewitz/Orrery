//! The lifecycle bus (#1932, experimental flag `hooks`; docs/hooks.md): the bus's own bounds. Each is
//! a count, not a time: nothing in the bus waits for a while to see whether more arrives.

use orrery_core::hooks::HOOK_LIMITS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LifecycleLimits {
    /// Deliveries one subscription holds for a consumer that has not taken them yet. Past it, the
    /// subscription stops holding that log's events and reads them from the log once the consumer
    /// catches up (`subscription.rs`); for the daemon's own records, which have no log, it records
    /// each one it could not hold as lost.
    pub queue: usize,
    /// Runs whose fold the live bus keeps. One more lets the least recently used idle one go; it is
    /// folded again from the run's log the next time that run appends.
    pub run_folds: usize,
    /// Subscriptions on one bus.
    pub subscriptions: usize,
    /// Plugin observers of one event.
    pub observers_per_event: usize,
    /// Plugin gates at one gate event: as many as hooks may run there.
    pub gates_per_event: usize,
}

pub const LIFECYCLE_LIMITS: LifecycleLimits = LifecycleLimits {
    queue: 1_024,
    run_folds: 256,
    subscriptions: 64,
    observers_per_event: 32,
    gates_per_event: HOOK_LIMITS.hooks_per_gate,
};

impl Default for LifecycleLimits {
    fn default() -> Self {
        LIFECYCLE_LIMITS
    }
}
