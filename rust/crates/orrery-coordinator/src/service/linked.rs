//! Watches on linked daemons (#1900): polled, one read at a time, and recorded under the thread's lock.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::{Result, Timeout, json};
use orrery_model::coordinator::*;
use orrery_model::*;

use super::waking::same_store;
use super::watching::{exhausted, watch_actor};
use super::{CoordinatorService, by_daemon, daemon_grant};
use crate::gateway::{LinkedEvents, LinkedWatchAsk, LinkedWatchRead};
use crate::watches::{LINKED_WATCH_BACKOFF_MAX_MS, linked_watch_signal};

/// The poll of a watch on a linked daemon (#1900): the next poll's timer, how many polls in a row found the
/// daemon unreachable (the backoff), and when a poll last had every check pass.
pub(super) struct LinkedPoll {
    pub thread_id: String,
    pub timer: RefCell<Option<Timeout>>,
    misses: Cell<u32>,
    pub heard_at: RefCell<Option<String>>,
}

impl LinkedPoll {
    pub(super) fn new(thread_id: &str) -> Self {
        LinkedPoll {
            thread_id: thread_id.to_owned(),
            timer: RefCell::default(),
            misses: Cell::new(0),
            heard_at: RefCell::default(),
        }
    }

    fn missed(&self) -> u32 {
        self.misses.set(self.misses.get().saturating_add(1));
        self.misses.get()
    }
}

/// What a poll's record left to do.
#[derive(Default)]
struct Recorded {
    /// When to poll next; `None` when the watch is over.
    next: Option<i64>,
    fired: bool,
}

impl CoordinatorService {
    /// The poll of `watch_id`, made if it has none.
    fn linked_poll(&self, thread_id: &str, watch_id: &str) -> Rc<LinkedPoll> {
        let mut polls = self.0.linked_polls.borrow_mut();
        let poll = polls.entry(watch_id.to_owned());
        poll.or_insert_with(|| Rc::new(LinkedPoll::new(thread_id))).clone()
    }

    /// Poll the watch `watch_id` on a linked daemon after `delay_ms`; one poll per watch at a time.
    pub(super) fn schedule_linked(&self, thread_id: &str, watch_id: &str, delay_ms: i64) {
        if !self.watching() {
            return;
        }
        let poll = self.linked_poll(thread_id, watch_id);
        let (me, entry) = (self.weak(), Rc::downgrade(&poll));
        let (thread_id, watch_id) = (thread_id.to_owned(), watch_id.to_owned());
        let timer = Timeout::new(u64::try_from(delay_ms).unwrap_or_default(), move || {
            let (Some(me), Some(entry)) = (me.get(), entry.upgrade()) else {
                return;
            };
            entry.timer.take();
            orrery_base::spawn(async move {
                let Err(error) = me.poll_linked(&thread_id, &watch_id).await else {
                    return;
                };
                me.options().logger.warn(
                    "coordinator could not poll a linked daemon's watch",
                    json!({ "threadId": thread_id, "watchId": watch_id, "error": error.to_js_string() }),
                );
                // A poll that failed here (the journal, say) is tried again, as a miss.
                let wait = me.linked_backoff(entry.missed());
                me.schedule_linked(&thread_id, &watch_id, wait);
            });
        });
        *poll.timer.borrow_mut() = Some(timer);
    }

    /// Stop polling `watch_id`.
    pub(super) fn drop_linked(&self, watch_id: &str) {
        let poll = self.0.linked_polls.borrow_mut().remove(watch_id);
        if let Some(poll) = poll {
            poll.timer.take();
        }
    }

    /// The wait before the next poll after `misses` unreachable polls in a row: doubling, bounded.
    fn linked_backoff(&self, misses: u32) -> i64 {
        let base = self.options().linked_watch_poll_ms;
        let doubled = base.saturating_mul(1 << misses.min(16));
        doubled.min(base.max(LINKED_WATCH_BACKOFF_MAX_MS))
    }

    /// One poll of a watch on a linked daemon (#1900). The read is made outside the thread's lock, on a
    /// verified connection of its own (`linked_watch_read`: ownership, approval, binding and store checked
    /// before anything is sent; the binding, and the owner's authority, the link's ownership and this poll's
    /// approval, again before each page); what it found is recorded under the lock, against the journal as it
    /// is then:
    ///
    /// - expired: a poll due after the watch's deadline opens no read, and a read the deadline passes sends no
    ///   further page (the deadline is asked with the approval before each page); either way the watch ends
    ///   `expired`, with nothing else recorded from the read.
    /// - unreachable: recorded once (`watch.link`, with when it was last heard), then polled with backoff;
    ///   after `COORDINATOR_LINKED_WATCH_UNREACHABLE_MINUTES` unreachable the watch ends `unreachable`. Never
    ///   the run's end, and nothing fires for it.
    /// - reachable again: recorded once, and the run is read on from the watch's cursor, so an event missed
    ///   while it was away fires once.
    /// - incomplete (the log kept moving under the pages): the events read in order before it stopped are acted
    ///   on as below and the cursor moves past them only; no recovery is recorded, the backoff grows as for a
    ///   miss, and the run is read on from there at the next poll.
    /// - a link, store, ownership or authority that no longer holds: the watch ends for it, fail closed.
    /// - events: as a local watch's, in order, with the owner's authority and the link's ownership asked again,
    ///   synchronously, before each fire.
    async fn poll_linked(&self, thread_id: &str, watch_id: &str) -> Result<()> {
        if !self.watching() {
            self.drop_linked(watch_id);
            return Ok(());
        }
        let poll = self.linked_poll(thread_id, watch_id);
        let first = self.open_thread(thread_id).await?;
        let set = first.as_ref().and_then(|thread| active_watch(thread, watch_id));
        let linked = set.and_then(|set| Some((set, set.daemon.clone()?)));
        let (Some(first), Some((set, daemon))) = (&first, linked) else {
            self.drop_linked(watch_id);
            return Ok(());
        };
        // A poll that comes due after the watch's deadline (a backoff timer, say) opens no read: the watch
        // ends `expired`, under the lock, against the journal as it is then.
        if coordinator_deadline_passed(&set.expires_at, &self.iso_now()) {
            let expire = async {
                if let Some(thread) = self.open_thread(thread_id).await?
                    && let Some(watch) = active_watch(&thread, watch_id)
                {
                    let reason = CoordinatorWatchEndReason::Expired;
                    self.end_watch(&thread, watch, reason, None).await?;
                }
                Ok::<_, orrery_base::OrreryError>(())
            };
            self.0.action_locks.run(thread_id, expire).await?;
            self.drop_linked(watch_id);
            return Ok(());
        }
        let approved = daemon_grant(first, &daemon);
        // Set once the watch's deadline passes while it is read: the read stops and the watch ends `expired`,
        // never for its authority or link, and nothing it read is recorded.
        let lapsed = Rc::new(Cell::new(false));
        // Asked before each page is sent: the approval holds while the watch's deadline has not passed and this
        // poll is still the watch's own (a watch ended, a thread closed or the service stopping drops it),
        // synchronously.
        let approval = {
            let (me, lapsed, approved, poll) = (self.clone(), lapsed.clone(), approved.clone(), poll.clone());
            let (expires_at, watch_id) = (set.expires_at.clone(), watch_id.to_owned());
            move || {
                if coordinator_deadline_passed(&expires_at, &me.iso_now()) {
                    lapsed.set(true);
                    return None;
                }
                let polls = me.0.linked_polls.borrow();
                let own = polls.get(&watch_id).is_some_and(|now| Rc::ptr_eq(now, &poll));
                approved.clone().filter(|_| own && me.watching())
            }
        };
        let ask = LinkedWatchAsk {
            actor: watch_actor(set),
            owner: first.owner.clone(),
            daemon,
            run_id: set.run_id.clone(),
            after: set.cursor.max(self.watch_seen(watch_id)),
            approved,
            approval: Some(Rc::new(approval)),
        };
        let read = self.gateway().linked_watch_read(ask).await;
        let record = self.record_linked(thread_id, watch_id, &poll, read, &lapsed);
        let Recorded { next, fired } = self.0.action_locks.run(thread_id, record).await?;
        if fired {
            self.wake_soon(thread_id);
        }
        if let Some(next) = next {
            self.schedule_linked(thread_id, watch_id, next);
            return Ok(());
        }
        let now = self.0.linked_polls.borrow().get(watch_id).cloned();
        if now.is_none_or(|now| now.timer.borrow().is_none()) {
            self.drop_linked(watch_id);
        }
        Ok(())
    }

    /// With the thread's action lock held: record what a poll of `watch_id` read.
    async fn record_linked(
        &self,
        thread_id: &str,
        watch_id: &str,
        poll: &LinkedPoll,
        read: LinkedWatchRead,
        lapsed: &Cell<bool>,
    ) -> Result<Recorded> {
        use CoordinatorWatchEndReason as End;
        let mut recorded = Recorded::default();
        let Some(thread) = self.open_thread(thread_id).await? else {
            return Ok(recorded);
        };
        let Some(watch) = active_watch(&thread, watch_id) else {
            return Ok(recorded);
        };
        let end = async |recorded: Recorded, reason: End| {
            self.end_watch(&thread, watch, reason, None).await?;
            Ok(recorded)
        };
        // Expiry first: a read the deadline stopped (or that returned after it) ends the watch `expired`, with
        // no link state, recovery or fire recorded from it.
        if lapsed.get() || coordinator_deadline_passed(&watch.expires_at, &self.iso_now()) {
            return end(recorded, End::Expired).await;
        }
        let (read, complete) = match read {
            LinkedWatchRead::Ended { reason, .. } => return end(recorded, reason.into()).await,
            LinkedWatchRead::Unreachable { last_heard_at, .. } => {
                let since = unreachable_since(watch);
                if let Some(since) = since {
                    let most = COORDINATOR_LINKED_WATCH_UNREACHABLE_MINUTES * 60_000;
                    if coordinator_instant(since).is_some_and(|since| since + most <= self.now()) {
                        return end(recorded, End::Unreachable).await;
                    }
                } else {
                    let state = CoordinatorEventWatchLinkState::Unreachable;
                    let mut link = CoordinatorEventWatchLink::new(watch_id.to_owned(), state);
                    link.last_heard_at = last_heard_at.or_else(|| poll.heard_at.borrow().clone());
                    self.append_to(thread_id, &thread.owner, by_daemon(link)).await?;
                }
                recorded.next = Some(self.linked_backoff(poll.missed()));
                return Ok(recorded);
            }
            LinkedWatchRead::Incomplete { read, .. } => (read, false),
            LinkedWatchRead::Ok(read) => (read, true),
        };
        let LinkedEvents {
            target, events, grant, ..
        } = read;
        // The store must still be the one the watch was set against.
        if watch.target.as_ref().is_some_and(|set| !same_store(&target, set)) {
            return end(recorded, End::LinkChanged).await;
        }
        let (actor, daemon) = (watch_actor(watch), watch.daemon.as_deref().unwrap_or_default());
        let refusal = || {
            let gateway = self.gateway();
            gateway.linked_watch_refusal(&actor, daemon, &thread.owner, Some(&grant))
        };
        // The owner's authority and the link's ownership as they stand now: no await before the first record.
        if let Some(why) = refusal() {
            return end(recorded, why.into()).await;
        }
        // A read that stopped short is no recovery: the link's state and the backoff stay as they were (one
        // more miss), and the cursor moves only past the events it read in order.
        if complete {
            poll.misses.set(0);
            *poll.heard_at.borrow_mut() = Some(self.iso_now());
            if unreachable_since(watch).is_some() {
                let state = CoordinatorEventWatchLinkState::Reachable;
                let link = CoordinatorEventWatchLink::new(watch_id.to_owned(), state);
                self.append_to(thread_id, &thread.owner, by_daemon(link)).await?;
            }
        }
        for event in &events {
            // What a fire recorded moved the cursor to is what `watch_seen` holds.
            if event.seq <= watch.cursor || event.seq <= self.watch_seen(watch_id) {
                continue;
            }
            let signal = linked_watch_signal(event);
            let signal = signal.filter(|signal| signal.terminal || watch.until.contains(&signal.condition));
            let mut fires = watch.fires.len();
            if let Some(signal) = &signal {
                // Asked again before each record: a grant or link that changed meanwhile ends the watch.
                if let Some(why) = refusal() {
                    return end(recorded, why.into()).await;
                }
                if watch.until.contains(&signal.condition) {
                    self.fire(&thread, watch_id, event.seq, signal).await?;
                    recorded.fired = true;
                    fires = self.fires_of(&thread, watch).await?;
                }
            }
            self.0.watch_seen.borrow_mut().insert(watch_id.to_owned(), event.seq);
            if let Some(signal) = signal {
                if signal.terminal {
                    return end(recorded, End::RunFinished).await;
                }
                if exhausted(watch, fires) {
                    return end(recorded, End::Exhausted).await;
                }
            }
        }
        recorded.next = Some(match complete {
            true => self.options().linked_watch_poll_ms,
            false => self.linked_backoff(poll.missed()),
        });
        Ok(recorded)
    }
}

fn active_watch<'a>(thread: &'a CoordinatorThread, watch_id: &str) -> Option<&'a CoordinatorWatch> {
    let watch = thread.watches.get(watch_id)?;
    (watch.status == CoordinatorActiveStatus::Active).then_some(watch)
}

/// Since when the watch's daemon is recorded unreachable.
fn unreachable_since(watch: &CoordinatorWatch) -> Option<&str> {
    let link = watch.link.as_ref()?;
    (link.state == CoordinatorEventWatchLinkState::Unreachable).then_some(&link.since)
}
