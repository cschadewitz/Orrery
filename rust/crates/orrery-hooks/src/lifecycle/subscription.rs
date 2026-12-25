//! The lifecycle bus (#1932, experimental flag `hooks`; docs/hooks.md): one consumer's subscription,
//! with a bounded queue.
//!
//! The bus offers each delivery synchronously, as its record becomes durable; the subscription
//! hands them to its consumer one at a time, in the order offered, awaiting each. A slow consumer
//! never slows a run or another consumer: what waits is this queue, and it holds at most
//! `capacity` deliveries.
//!
//! When the queue is full, nothing of a durable log is dropped. The subscription stops holding that
//! log's deliveries, remembers the first it could not hold and the newest offered since, and,
//! once the consumer has taken what is queued, reads the log back (`replay_lifecycle`) and delivers
//! that stretch from it, until it has caught up with what the bus offered meanwhile. The consumer
//! sees every delivery of every log once, in log order; only the time it sees them changes. A daemon
//! record has no log to read back, so one that does not fit is recorded as lost
//! (`LifecycleConsumer::lost`) instead.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{LocalBoxFuture, OrreryError, Promise, Result, caught};
use orrery_core::hooks::HookEventName;

use super::cursor::{LifecycleCursor, LifecycleDelivery, LifecycleLog, LifecycleSourceKind, compare_cursors, log_key};

/// Something that reads the bus: the hook journal, a coordinator watch, a peer or trigger feed, plugins.
#[async_trait(?Send)]
pub trait LifecycleConsumer {
    /// Names the consumer in the bus's problem reports.
    fn name(&self) -> &str;

    /// Only these events; every observe event when `None`.
    fn names(&self) -> Option<Vec<HookEventName>> {
        None
    }

    /// Take one delivery. The next waits until this settles; an error is reported and the stream
    /// goes on, so a consumer that must not lose one records it before it returns.
    async fn deliver(&self, delivery: LifecycleDelivery) -> Result<()>;

    /// A daemon record that did not fit in the queue and has no log to be read back from.
    fn lost(&self, _cursor: &LifecycleCursor, _name: HookEventName) -> Result<()> {
        Ok(())
    }
}

/// Every delivery of a log, as a replay yields it.
pub type LifecycleReplay = Rc<dyn Fn(LifecycleLog) -> LocalBoxFuture<'static, Result<Vec<LifecycleDelivery>>>>;

#[derive(Clone)]
pub struct LifecycleSubscriptionOptions {
    pub capacity: usize,
    pub replay: LifecycleReplay,
    pub problem: Rc<dyn Fn(String, Option<OrreryError>)>,
    /// Called whenever the subscription may have become idle.
    pub changed: Rc<dyn Fn()>,
}

struct Behind {
    log: LifecycleLog,
    /// The first delivery not held: catching up starts here.
    from: LifecycleCursor,
    /// The newest delivery offered since. Caught up once one at or after it is delivered.
    latest: LifecycleCursor,
}

/// One consumer's place on the bus. Clones are the same subscription.
#[derive(Clone)]
pub struct LifecycleSubscription(Rc<Inner>);

struct Inner {
    consumer: Rc<dyn LifecycleConsumer>,
    names: Option<Vec<HookEventName>>,
    options: LifecycleSubscriptionOptions,
    detach: RefCell<Option<Box<dyn FnOnce()>>>,
    queue: RefCell<VecDeque<LifecycleDelivery>>,
    behind: RefCell<IndexMap<String, Behind>>,
    draining: Cell<bool>,
    closed: Cell<bool>,
    lost_count: Cell<u64>,
}

impl LifecycleSubscription {
    pub fn new(
        consumer: Rc<dyn LifecycleConsumer>,
        options: LifecycleSubscriptionOptions,
        detach: impl FnOnce() + 'static,
    ) -> Self {
        LifecycleSubscription(Rc::new(Inner {
            names: consumer.names(),
            consumer,
            options,
            detach: RefCell::new(Some(Box::new(detach))),
            queue: RefCell::default(),
            behind: RefCell::default(),
            draining: Cell::new(false),
            closed: Cell::new(false),
            lost_count: Cell::new(0),
        }))
    }

    pub fn consumer(&self) -> &Rc<dyn LifecycleConsumer> {
        &self.0.consumer
    }

    /// Daemon records that did not fit, since the subscription opened.
    pub fn lost_count(&self) -> u64 {
        self.0.lost_count.get()
    }

    /// Deliveries held for the consumer now; never more than its capacity.
    pub fn queued(&self) -> usize {
        self.0.queue.borrow().len()
    }

    /// Whether nothing is queued, being delivered or still to be read back.
    pub fn idle(&self) -> bool {
        let own = &self.0;
        own.closed.get() || (!own.draining.get() && own.queue.borrow().is_empty() && own.behind.borrow().is_empty())
    }

    pub(super) fn same_as(&self, other: &LifecycleSubscription) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    /// Stop: nothing more is delivered.
    pub fn close(&self) {
        let own = &self.0;
        if own.closed.replace(true) {
            return;
        }
        own.queue.borrow_mut().clear();
        own.behind.borrow_mut().clear();
        let detach = own.detach.borrow_mut().take();
        if let Some(detach) = detach {
            detach();
        }
        (own.options.changed)();
    }

    /// Called by the bus for every delivery, in order per log.
    pub fn offer(&self, delivery: &LifecycleDelivery) {
        let own = &self.0;
        if own.closed.get() || !own.takes(delivery.event.name) {
            return;
        }
        let cursor = &delivery.cursor;
        let log = cursor.log();
        let key = log_key(&log);
        if let Some(behind) = own.behind.borrow_mut().get_mut(&key) {
            behind.latest = cursor.clone();
            return;
        }
        if own.queue.borrow().len() >= own.options.capacity {
            if cursor.source == LifecycleSourceKind::Daemon {
                own.lost_count.set(own.lost_count.get() + 1);
                if let Err(error) = own.consumer.lost(cursor, delivery.event.name) {
                    own.problem(
                        format!("{} failed to record a lost daemon record", own.consumer.name()),
                        Some(error),
                    );
                }
                return;
            }
            own.behind.borrow_mut().insert(
                key,
                Behind {
                    log,
                    from: cursor.clone(),
                    latest: cursor.clone(),
                },
            );
            return;
        }
        own.queue.borrow_mut().push_back(delivery.clone());
        self.drain();
    }

    fn drain(&self) {
        let own = &self.0;
        if own.closed.get() || own.draining.replace(true) {
            return;
        }
        let subscription = self.clone();
        // The first delivery leaves the queue now, before another is offered.
        Promise::start(async move {
            let own = &subscription.0;
            own.run().await;
            own.draining.set(false);
            let more = !own.queue.borrow().is_empty() || !own.behind.borrow().is_empty();
            if !own.closed.get() && more {
                subscription.drain();
            } else {
                (own.options.changed)();
            }
        });
    }
}

impl Inner {
    fn takes(&self, name: HookEventName) -> bool {
        self.names.as_ref().is_none_or(|names| names.contains(&name))
    }

    fn problem(&self, message: String, cause: Option<OrreryError>) {
        (self.options.problem)(message, cause);
    }

    async fn run(&self) {
        loop {
            if self.closed.get() {
                return;
            }
            let next = self.queue.borrow_mut().pop_front();
            if let Some(next) = next {
                self.deliver(next).await;
                continue;
            }
            let Some(key) = self.behind.borrow().keys().next().cloned() else {
                return;
            };
            self.catch_up(&key).await;
        }
    }

    async fn deliver(&self, delivery: LifecycleDelivery) {
        let name = delivery.event.name;
        if let Err(error) = caught(self.consumer.deliver(delivery)).await {
            self.problem(format!("{} failed on {name}", self.consumer.name()), Some(error));
        }
    }

    /// Deliver the log at `key` from the log, from where it fell behind up to the newest delivery
    /// offered. Only what was offered is read back: anything newer is offered later and queued then,
    /// so nothing is delivered twice.
    async fn catch_up(&self, key: &str) {
        let Some((log, from)) = self
            .behind
            .borrow()
            .get(key)
            .map(|behind| (behind.log.clone(), behind.from.clone()))
        else {
            return;
        };
        let last = match self.read_back(key, &log, &from).await {
            Ok(ReadBack::Closed) => return,
            Ok(ReadBack::UpTo(last)) => last,
            Err(error) => {
                // The log could not be read back: those deliveries are reported, not silently skipped.
                self.behind.borrow_mut().shift_remove(key);
                self.problem(
                    format!(
                        "{} could not catch up on {} {} from seq {}",
                        self.consumer.name(),
                        log.source,
                        log.key,
                        from.seq
                    ),
                    Some(error),
                );
                return;
            }
        };
        let Some(last) = last else {
            // Every offered delivery was durable before it was offered, so the log holds `from`. A log
            // that does not has been rewritten under the bus; say so rather than wait for it forever.
            self.behind.borrow_mut().shift_remove(key);
            self.problem(
                format!(
                    "{}: {} {} no longer holds seq {}",
                    self.consumer.name(),
                    log.source,
                    log.key,
                    from.seq
                ),
                None,
            );
            return;
        };
        let mut all = self.behind.borrow_mut();
        let Some(behind) = all.get_mut(key) else { return };
        if compare_cursors(&last, &behind.latest).is_ok_and(|order| order.is_ge()) {
            all.shift_remove(key);
        } else {
            behind.from = LifecycleCursor {
                index: last.index + 1,
                ..last
            };
        }
    }

    async fn read_back(&self, key: &str, log: &LifecycleLog, from: &LifecycleCursor) -> Result<ReadBack> {
        let mut last = None;
        for delivery in (self.options.replay)(log.clone()).await? {
            if self.closed.get() {
                return Ok(ReadBack::Closed);
            }
            if compare_cursors(&delivery.cursor, from)?.is_lt() {
                continue;
            }
            // Past what the bus has offered: the bus offers it later, and it is queued then.
            let past = match self.behind.borrow().get(key) {
                Some(behind) => compare_cursors(&delivery.cursor, &behind.latest)?.is_gt(),
                None => return Ok(ReadBack::Closed),
            };
            if past {
                break;
            }
            if !self.takes(delivery.event.name) {
                continue;
            }
            last = Some(delivery.cursor.clone());
            self.deliver(delivery).await;
        }
        Ok(ReadBack::UpTo(last))
    }
}

enum ReadBack {
    /// The subscription closed meanwhile.
    Closed,
    /// The last delivery handed on.
    UpTo(Option<LifecycleCursor>),
}
