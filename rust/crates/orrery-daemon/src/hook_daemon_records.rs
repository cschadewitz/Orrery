//! Hooks (#1937, experimental flag `hooks`; docs/hooks.md "Observe events"): the daemon's own
//! lifecycle records, published on the lifecycle bus by `orrery serve`. The bus exists only with
//! the flag on, so with it off nothing here publishes anything. From
//! packages/cli/src/hook-daemon-records.ts.
//!
//! - `daemon.started` once the daemon serves;
//! - `config.applied` for each configuration generation the daemon activates after that, with the
//!   generation's id and the saved file's revision, never its text;
//! - `daemon.stopping` when it is asked to stop, before it closes.
//!
//! The daemon's fourth record, `remote.changed`, is published where a remote's state is followed
//! (`remote_sessions`).

use std::cell::RefCell;
use std::rc::Rc;

use orrery_admission::configuration_generation::ConfigurationGenerations;
use orrery_base::{Clock, Subscription};
use orrery_hooks::lifecycle::{DaemonLifecycleRecord, LifecycleBus};

/// The daemon's configuration generations, as these records follow them.
pub trait FollowedGenerations {
    /// The active generation's id, and the revision of the saved file it was made from.
    fn active(&self) -> (String, String);
    fn on_change(&self, listener: Box<dyn Fn()>) -> Subscription;
}

impl FollowedGenerations for ConfigurationGenerations {
    fn active(&self) -> (String, String) {
        let snapshot = &self.current().snapshot;
        (snapshot.id.clone(), snapshot.saved_revision.clone())
    }

    fn on_change(&self, listener: Box<dyn Fn()>) -> Subscription {
        ConfigurationGenerations::on_change(self, move |_| listener())
    }
}

pub struct DaemonLifecycleRecords {
    bus: LifecycleBus,
    clock: Rc<dyn Clock>,
    /// Until `stopping`.
    following: RefCell<Option<Subscription>>,
}

/// Publish `daemon.started` now and `config.applied` per activated generation; `None` without a bus.
pub fn publish_daemon_lifecycle(
    bus: Option<&LifecycleBus>,
    generations: Rc<dyn FollowedGenerations>,
    clock: Rc<dyn Clock>,
) -> Option<DaemonLifecycleRecords> {
    let bus = bus?.clone();
    bus.publish_daemon(&DaemonLifecycleRecord::DaemonStarted { at: clock.iso_now() });
    let last = RefCell::new(generations.active().0);
    let applied = {
        let (bus, clock) = (bus.clone(), clock.clone());
        let active = Rc::downgrade(&generations);
        move || {
            let Some(active) = active.upgrade() else { return };
            let (generation_id, revision) = active.active();
            if last.replace(generation_id.clone()) == generation_id {
                return;
            }
            bus.publish_daemon(&DaemonLifecycleRecord::ConfigApplied {
                at: clock.iso_now(),
                generation_id,
                revision,
            });
        }
    };
    let following = generations.on_change(Box::new(applied));
    Some(DaemonLifecycleRecords {
        bus,
        clock,
        following: RefCell::new(Some(following)),
    })
}

impl DaemonLifecycleRecords {
    /// Publish `daemon.stopping` and stop following generations.
    pub fn stopping(&self) {
        let Some(following) = self.following.take() else {
            return;
        };
        drop(following);
        self.bus.publish_daemon(&DaemonLifecycleRecord::DaemonStopping {
            at: self.clock.iso_now(),
        });
    }
}
