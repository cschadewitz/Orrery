//! Hooks (#1935, experimental flag `hooks`; docs/hooks.md "Durability, concurrency and limits"): the
//! daemon-wide limit on command hook processes running at once, `hooks.limits.maxConcurrent`. The
//! daemon makes one and gives it to every run; a run waits for a slot first-come first-served, and
//! the wait spends that run's own timeout (its signal aborts the wait).

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use orrery_base::{AbortListener, AbortReason, AbortSignal, OrreryError, Promise, Resolver, Result};

type Granted = std::result::Result<HookProcessSlot, AbortReason>;

#[derive(Debug, Clone)]
pub struct HookProcessSlots(Rc<Slots>);

struct Slots {
    limit: usize,
    running: Cell<usize>,
    queue: RefCell<VecDeque<Waiting>>,
    next: Cell<u64>,
}

struct Waiting {
    id: u64,
    grant: Resolver<Granted>,
    _on_abort: AbortListener,
}

impl std::fmt::Debug for Slots {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HookProcessSlots")
            .field("limit", &self.limit)
            .field("running", &self.running.get())
            .field("waiting", &self.queue.borrow().len())
            .finish()
    }
}

/// A slot. It is given back by [`release`](Self::release), or with the last copy of it.
#[derive(Debug, Clone)]
pub struct HookProcessSlot(Rc<Held>);

#[derive(Debug)]
struct Held {
    slots: Rc<Slots>,
    released: Cell<bool>,
}

impl HookProcessSlot {
    fn new(slots: &Rc<Slots>) -> Self {
        HookProcessSlot(Rc::new(Held {
            slots: slots.clone(),
            released: Cell::new(false),
        }))
    }

    /// Give the slot back; safe to call more than once.
    pub fn release(&self) {
        self.0.release();
    }
}

impl Held {
    fn release(&self) {
        if self.released.replace(true) {
            return;
        }
        let slots = &self.slots;
        slots.running.set(slots.running.get() - 1);
        let next = slots.queue.borrow_mut().pop_front();
        if let Some(next) = next {
            slots.running.set(slots.running.get() + 1);
            next.grant.resolve(Ok(HookProcessSlot::new(slots)));
        }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.release();
    }
}

impl HookProcessSlots {
    pub fn new(limit: i64) -> Result<Self> {
        let limit = usize::try_from(limit)
            .ok()
            .filter(|limit| *limit >= 1)
            .ok_or_else(|| OrreryError::plain("maxConcurrent is a whole number, at least 1"))?;
        Ok(HookProcessSlots(Rc::new(Slots {
            limit,
            running: Cell::new(0),
            queue: RefCell::default(),
            next: Cell::new(0),
        })))
    }

    pub fn limit(&self) -> usize {
        self.0.limit
    }

    /// Slots held now.
    pub fn running(&self) -> usize {
        self.0.running.get()
    }

    /// Runs waiting for one.
    pub fn waiting(&self) -> usize {
        self.0.queue.borrow().len()
    }

    /// A slot, or the reason `signal` was aborted with. The place in the queue is taken before this returns.
    pub fn acquire(&self, signal: &AbortSignal) -> Promise<Granted> {
        let slots = &self.0;
        if let Some(reason) = signal.reason() {
            return Promise::resolved(Err(reason));
        }
        if slots.running.get() < slots.limit {
            slots.running.set(slots.running.get() + 1);
            return Promise::resolved(Ok(HookProcessSlot::new(slots)));
        }
        let (granted, grant) = Promise::with_resolver();
        let id = slots.next.replace(slots.next.get() + 1);
        let weak = Rc::downgrade(slots);
        let on_abort = signal.on_abort(move |reason| {
            let Some(slots) = weak.upgrade() else { return };
            let mut queue = slots.queue.borrow_mut();
            let entry = queue
                .iter()
                .position(|entry| entry.id == id)
                .and_then(|at| queue.remove(at));
            drop(queue);
            if let Some(entry) = entry {
                entry.grant.resolve(Err(reason.clone()));
            }
        });
        slots.queue.borrow_mut().push_back(Waiting {
            id,
            grant,
            _on_abort: on_abort,
        });
        granted
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orrery_base::AbortController;
    use orrery_testkit::{local, settle};

    fn slots(limit: i64) -> HookProcessSlots {
        HookProcessSlots::new(limit).unwrap()
    }

    #[test]
    fn grants_up_to_the_limit_then_queues_first_come_first_served() {
        local(async {
            let slots = slots(2);
            let never = AbortSignal::never();
            let a = slots.acquire(&never).await.unwrap();
            let _b = slots.acquire(&never).await.unwrap();
            let (third, fourth) = (slots.acquire(&never), slots.acquire(&never));
            assert_eq!((slots.running(), slots.waiting()), (2, 2));
            a.release();
            a.release();
            let release_third = third.await.unwrap();
            settle().await;
            assert!(!fourth.is_settled());
            assert_eq!((slots.running(), slots.waiting()), (2, 1));
            release_third.release();
            fourth.await.unwrap();
        });
    }

    #[test]
    fn an_aborted_wait_leaves_the_queue_and_takes_no_slot() {
        local(async {
            let slots = slots(1);
            let held = slots.acquire(&AbortSignal::never()).await.unwrap();
            let controller = AbortController::new();
            let waiting = slots.acquire(&controller.signal());
            controller.abort("timeout");
            assert_eq!(waiting.await.unwrap_err().to_js_string(), "timeout");
            assert_eq!(slots.waiting(), 0);
            held.release();
            assert_eq!(slots.running(), 0);
        });
    }

    #[test]
    fn an_already_aborted_signal_is_refused() {
        local(async {
            let reason = slots(1).acquire(&AbortSignal::aborted_with("gone")).await;
            assert_eq!(reason.unwrap_err().to_js_string(), "gone");
        });
    }

    #[test]
    fn a_limit_under_one_is_refused() {
        for limit in [0, -1] {
            assert_eq!(
                HookProcessSlots::new(limit).unwrap_err().message(),
                "maxConcurrent is a whole number, at least 1"
            );
        }
    }

    #[test]
    fn a_slot_nobody_takes_goes_to_the_next() {
        local(async {
            let slots = slots(1);
            let never = AbortSignal::never();
            let held = slots.acquire(&never).await.unwrap();
            drop(slots.acquire(&never));
            let next = slots.acquire(&never);
            held.release();
            next.await.unwrap().release();
            assert_eq!((slots.running(), slots.waiting()), (0, 0));
        });
    }
}
