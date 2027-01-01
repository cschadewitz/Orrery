//! The generation a run event's hooks were resolved under, kept beside that very event.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use orrery_base::{OrreryError, Result};
use orrery_hooks::hooks::HookEnvelopeRedaction;
use orrery_hooks::lifecycle::{LifecycleEvent, RawLifecycleEvent};

/// The generation each run event was admitted under, carried with that event object itself: the
/// dispatcher hands the same event to `scope` and then to `writable_roots` within an attempt, so no
/// other dispatch work can evict it between scope resolution and root validation (a run-ID cache
/// could). A miss re-resolves; if the run's generation is unavailable it fails, so the launch
/// check fails closed instead of validating against current roots only.
pub struct AdmittedGenerations<G>(Rc<ByEvent<G>>);

/// By the event's address, which each entry's `Remembered` keeps in use for as long as the entry is
/// here.
type ByEvent<G> = RefCell<HashMap<*const LifecycleEvent, Admitted<G>>>;

struct Admitted<G> {
    generation: G,
    holders: usize,
}

/// Keeps what `AdmittedGenerations::remember` was told about one event until this is dropped.
#[must_use]
pub struct Remembered<G> {
    event: RawLifecycleEvent,
    generations: Rc<ByEvent<G>>,
}

fn address(event: &RawLifecycleEvent) -> *const LifecycleEvent {
    std::ptr::from_ref(&**event)
}

impl<G> Default for AdmittedGenerations<G> {
    fn default() -> Self {
        AdmittedGenerations(Rc::default())
    }
}

impl<G: Clone + 'static> AdmittedGenerations<G> {
    /// The dispatcher holds an attempt's scope to the attempt's end, so whoever makes that scope lets
    /// it hold the answer (`Remembered::with`).
    pub fn remember(&self, event: &RawLifecycleEvent, generation: G) -> Remembered<G> {
        let mut generations = self.0.borrow_mut();
        let holders = generations.get(&address(event)).map_or(0, |known| known.holders);
        let admitted = Admitted {
            generation,
            holders: holders + 1,
        };
        generations.insert(address(event), admitted);
        Remembered {
            event: event.clone(),
            generations: self.0.clone(),
        }
    }

    pub async fn admitted(&self, event: &RawLifecycleEvent, resolve: impl AsyncFnOnce() -> Option<G>) -> Result<G> {
        let remembered = self
            .0
            .borrow()
            .get(&address(event))
            .map(|known| known.generation.clone());
        if let Some(remembered) = remembered {
            return Ok(remembered);
        }
        let resolved = resolve().await;
        resolved.ok_or_else(unavailable)
    }
}

/// Nothing may be checked against the current roots alone in its place.
pub(super) fn unavailable() -> OrreryError {
    OrreryError::plain("hook dispatch: the run's admitted generation is unavailable")
}

impl<G: 'static> Remembered<G> {
    /// `redaction`, which keeps this too for as long as anything holds it.
    pub fn with(self, redaction: HookEnvelopeRedaction) -> HookEnvelopeRedaction {
        HookEnvelopeRedaction::new(move |value| {
            let _kept = &self;
            redaction.value(value)
        })
    }
}

impl<G> Drop for Remembered<G> {
    fn drop(&mut self) {
        let mut generations = self.generations.borrow_mut();
        let Some(known) = generations.get_mut(&address(&self.event)) else {
            return;
        };
        known.holders -= 1;
        if known.holders == 0 {
            generations.remove(&address(&self.event));
        }
    }
}
