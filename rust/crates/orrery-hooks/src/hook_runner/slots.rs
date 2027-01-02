//! Hooks (#1935, experimental flag `hooks`; docs/hooks.md "Durability, concurrency and limits"): the
//! daemon-wide limit on command hook processes running at once, `hooks.limits.maxConcurrent`. The
//! daemon makes one and gives it to every run; a run waits for a slot, and the wait spends that
//! run's own timeout (its signal aborts the wait).
//!
//! A hook at a gate event holds up the run that waits for its answer, and an answer that comes too
//! late is a refusal. So hooks that only observe never have every slot (#2681):
//! [`hook_slots_for_gates`] of them are kept for gates, and a free slot goes to a waiting gate hook
//! first. Within each kind it is first-come first-served. A limit of 1 has nothing to keep: there
//! a gate hook only goes first.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use orrery_base::{AbortListener, AbortReason, AbortSignal, OrreryError, Promise, Resolver, Result};
use orrery_model::hooks::{HookEventName, is_hook_gate_event};

type Granted = std::result::Result<HookProcessSlot, AbortReason>;

/// How many of `limit` slots hooks that only observe never take: a quarter, and one at least.
pub fn hook_slots_for_gates(limit: usize) -> usize {
    if limit == 1 { 0 } else { (limit / 4).max(1) }
}

#[derive(Debug, Clone)]
pub struct HookProcessSlots(Rc<Slots>);

struct Slots {
    limit: usize,
    kinds: [Kind; 2],
    next: Cell<u64>,
}

/// The places of [`Slots::kinds`], in the order a free slot is offered.
const GATE: usize = 0;
const OBSERVE: usize = 1;

struct Kind {
    running: Cell<usize>,
    most: usize,
    queue: RefCell<VecDeque<Waiting>>,
}

struct Waiting {
    id: u64,
    grant: Resolver<Granted>,
    _on_abort: AbortListener,
}

impl Kind {
    fn new(most: usize) -> Self {
        Kind {
            running: Cell::new(0),
            most,
            queue: RefCell::default(),
        }
    }
}

impl Slots {
    fn running(&self) -> usize {
        self.kinds.iter().map(|kind| kind.running.get()).sum()
    }

    fn waiting(&self) -> usize {
        self.kinds.iter().map(|kind| kind.queue.borrow().len()).sum()
    }

    fn free(&self, kind: usize) -> bool {
        self.running() < self.limit && self.kinds[kind].running.get() < self.kinds[kind].most
    }

    fn take(self: &Rc<Self>, kind: usize) -> HookProcessSlot {
        let running = &self.kinds[kind].running;
        running.set(running.get() + 1);
        HookProcessSlot(Rc::new(Held {
            slots: self.clone(),
            kind,
            released: Cell::new(false),
        }))
    }
}

impl std::fmt::Debug for Slots {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HookProcessSlots")
            .field("limit", &self.limit)
            .field("running", &self.running())
            .field("waiting", &self.waiting())
            .finish()
    }
}

/// A slot. It is given back by [`release`](Self::release), or with the last copy of it.
#[derive(Debug, Clone)]
pub struct HookProcessSlot(Rc<Held>);

#[derive(Debug)]
struct Held {
    slots: Rc<Slots>,
    kind: usize,
    released: Cell<bool>,
}

impl HookProcessSlot {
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
        let running = &slots.kinds[self.kind].running;
        running.set(running.get() - 1);
        // One slot came free, so one waiting run at most may start.
        for kind in [GATE, OBSERVE] {
            if !slots.free(kind) {
                continue;
            }
            let next = slots.kinds[kind].queue.borrow_mut().pop_front();
            if let Some(next) = next {
                next.grant.resolve(Ok(slots.take(kind)));
                return;
            }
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
            kinds: [Kind::new(limit), Kind::new(limit - hook_slots_for_gates(limit))],
            next: Cell::new(0),
        })))
    }

    pub fn limit(&self) -> usize {
        self.0.limit
    }

    /// Slots held now.
    pub fn running(&self) -> usize {
        self.0.running()
    }

    /// Runs waiting for one.
    pub fn waiting(&self) -> usize {
        self.0.waiting()
    }

    /// A slot for a hook at `event`, or the reason `signal` was aborted with. The place in the queue is
    /// taken before this returns.
    pub fn acquire(&self, signal: &AbortSignal, event: HookEventName) -> Promise<Granted> {
        let slots = &self.0;
        if let Some(reason) = signal.reason() {
            return Promise::resolved(Err(reason));
        }
        let kind = if is_hook_gate_event(event) { GATE } else { OBSERVE };
        if slots.free(kind) {
            return Promise::resolved(Ok(slots.take(kind)));
        }
        let (granted, grant) = Promise::with_resolver();
        let id = slots.next.replace(slots.next.get() + 1);
        let weak = Rc::downgrade(slots);
        let on_abort = signal.on_abort(move |reason| {
            let Some(slots) = weak.upgrade() else { return };
            let mut queue = slots.kinds[kind].queue.borrow_mut();
            let entry = queue
                .iter()
                .position(|entry| entry.id == id)
                .and_then(|at| queue.remove(at));
            drop(queue);
            if let Some(entry) = entry {
                entry.grant.resolve(Err(reason.clone()));
            }
        });
        slots.kinds[kind].queue.borrow_mut().push_back(Waiting {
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

    const AT_GATE: HookEventName = HookEventName::ToolPre;
    const AT_OBSERVE: HookEventName = HookEventName::RunStarted;

    fn slots(limit: i64) -> HookProcessSlots {
        HookProcessSlots::new(limit).unwrap()
    }

    #[test]
    fn grants_up_to_the_limit_then_queues_first_come_first_served() {
        local(async {
            let slots = slots(2);
            let never = AbortSignal::never();
            let a = slots.acquire(&never, AT_GATE).await.unwrap();
            let _b = slots.acquire(&never, AT_GATE).await.unwrap();
            let (third, fourth) = (slots.acquire(&never, AT_GATE), slots.acquire(&never, AT_GATE));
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
            let held = slots.acquire(&AbortSignal::never(), AT_GATE).await.unwrap();
            let controller = AbortController::new();
            let waiting = slots.acquire(&controller.signal(), AT_GATE);
            controller.abort("timeout");
            assert_eq!(waiting.await.unwrap_err().to_js_string(), "timeout");
            assert_eq!(slots.waiting(), 0);
            held.release();
            assert_eq!(slots.running(), 0);
        });
    }

    #[test]
    fn slots_are_kept_for_hooks_at_a_gate_however_many_hooks_observe() {
        assert_eq!([1, 2, 3, 4, 8, 16].map(hook_slots_for_gates), [0, 1, 1, 1, 2, 4]);
        local(async {
            let slots = slots(16);
            let never = AbortSignal::never();
            let mut observers: VecDeque<_> = (0..20).map(|_| slots.acquire(&never, AT_OBSERVE)).collect();
            assert_eq!((slots.running(), slots.waiting()), (12, 8));
            let mut gates = Vec::new();
            for _ in 0..4 {
                gates.push(slots.acquire(&never, AT_GATE).await.unwrap());
            }
            assert_eq!((slots.running(), slots.waiting()), (16, 8));
            // A gate's own slot coming free is not one an observer may take.
            gates.pop().unwrap().release();
            assert_eq!((slots.running(), slots.waiting()), (15, 8));
            observers.pop_front().unwrap().await.unwrap().release();
            assert_eq!((slots.running(), slots.waiting()), (15, 7));
            observers[11].clone().await.unwrap();
        });
    }

    #[test]
    fn a_free_slot_goes_to_a_waiting_gate_hook_before_an_older_observer_also_with_one_slot() {
        local(async {
            let slots = slots(1);
            let never = AbortSignal::never();
            let held = slots.acquire(&never, AT_OBSERVE).await.unwrap();
            let (observer, gate) = (slots.acquire(&never, AT_OBSERVE), slots.acquire(&never, AT_GATE));
            held.release();
            let first = gate.await.unwrap();
            settle().await;
            assert!(!observer.is_settled());
            first.release();
            observer.await.unwrap();
        });
    }

    #[test]
    fn an_already_aborted_signal_is_refused() {
        local(async {
            let reason = slots(1).acquire(&AbortSignal::aborted_with("gone"), AT_GATE).await;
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
            let held = slots.acquire(&never, AT_GATE).await.unwrap();
            drop(slots.acquire(&never, AT_GATE));
            let next = slots.acquire(&never, AT_GATE);
            held.release();
            next.await.unwrap().release();
            assert_eq!((slots.running(), slots.waiting()), (0, 0));
        });
    }
}
