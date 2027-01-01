//! A device's invalidation feed (#472, protocol 2.122; experimental flag `mobile-companion`): what
//! `mobile.watch` starts on a socket. The transport (socket.rs) owns the connection and this owns
//! what travels on it, the way `Subscription` does for a desktop.
//!
//! A device is never sent a run notification. This turns each one into at most a
//! `mobile.invalidated`: a collection to reread, the run, and that run's position. No status, no
//! step, no question, no answer, no error and no event leaves; the phone learns that something moved
//! and reads it through the facade, which decides again what it may see.
//!
//! The rules, in the order a change meets them:
//!
//! 1. **Derived from the existing run notifications** (`notifications_for`, and the live-input
//!    expiry), so the feed can never report something the desktop's stream would not.
//! 2. **A bounded intake, which no frame reflects.** A source event is turned into its collections
//!    and run at once, synchronously, and folded into at most one intake entry per collection and
//!    run, [`MOBILE_WATCH_MAX_PENDING`] entries at most. Nothing else of the event is kept. Nothing
//!    in the intake has passed the device's check yet, so nothing about it may reach the device: an
//!    entry past the bound is dropped silently ([`MobileWatch::unheard`] counts them, for
//!    diagnostics), with no frame, no `session` resync and no end of the feed. Otherwise a flood of
//!    runs the device may not read could make a run-scoped device see an overflow, which would tell
//!    it that something it cannot see was busy (the #2104 boundary). What a full intake costs is the
//!    change itself, whoever could have read it. Stopping the feed drops what is in the intake.
//! 3. **Admitted one by one, one at a time.** Each intake entry is put to the Authorizer's
//!    per-notification check for a device (`allows_mobile_invalidation`: `mobile.read`, and the run
//!    within the device's own scope) under the authority last seen, with at most one check in flight
//!    per feed. An entry the check refuses leaves nothing behind: no frame, no held state, no timer,
//!    no count toward any bound, and not even a read of the device's authority, so a refused run
//!    cannot change when a `policy` resync or the end of the feed happens either. Only admitted work
//!    is held after that, and only admitted work can fill a bound the device can see (rule 5).
//! 4. **Authority is rechecked once an entry is admitted**, and again before a held invalidation is
//!    sent: the window's follow-up waits for the same check again, in its own lane beside the intake,
//!    so a full intake never drops a change the device was already admitted for. A device that may no
//!    longer read ends the feed, and the socket closes. A device whose scope or policy moved is told
//!    to reread its session, and the invalidation decided under the old scope is dropped.
//! 5. **Coalesced, bounded by admitted work.** At most one invalidation for one collection and run
//!    per `MOBILE_INVALIDATION_INTERVAL_MS`. The first goes at once; what arrives inside the window
//!    is folded into one more, sent when the window closes, carrying the highest position seen. Past
//!    [`MOBILE_WATCH_MAX_KEYS`] admitted runs moving at once, the rest fold into one invalidation of
//!    the whole collection, so memory and frames stay bounded however many runs are in scope. That is
//!    the feed's only coarse signal, and it counts admitted runs only.
//!
//! Which notification invalidates what ([`invalidations_for`]): a run's or a step's status
//! invalidates `runs`; a run's status also invalidates `attention` (a failed run is listed there, and
//! an ended run stops waiting); an input opened, answered or expired invalidates `attention`; an
//! artifact event invalidates `runs`. Agent output invalidates nothing: none of it is in a mobile
//! packet.

#[cfg(test)]
#[path = "mobile_watch_test.rs"]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_auth::artifact_projection::artifact_event;
use orrery_auth::changes::SubscriptionSource;
use orrery_auth::notifications::{DaemonNotification, notifications_for};
use orrery_auth::{Authorizer, Principal};
use orrery_base::{Json, Promise, Result, Subscription, caught, json};
use orrery_control::live_input_notifications::{LiveInputChangeSource, live_input_invalidated};
use orrery_core::events::public_event;
use orrery_js::json::to_value;
use orrery_js::number::MAX_SAFE_INTEGER;
use orrery_protocol::envelope::NotificationMessage;
use orrery_protocol::mobile::{
    MOBILE_INVALIDATED, MOBILE_INVALIDATION_INTERVAL_MS, MobileInvalidatedParams,
    MobileInvalidatedParamsCollection as Collection, parse_mobile_invalidated,
};
use orrery_protocol::subscriptions::NotificationMethod;

use crate::mobile_facade::{MobileReadAuthority, MobileViewer};
use crate::timers::{Timer, set_timeout};

/// Runs (per collection) a feed tracks at once before it invalidates the whole collection.
pub const MOBILE_WATCH_MAX_KEYS: usize = 256;
/// Collection-and-run entries a feed's intake holds while they wait for their first check. An entry
/// past this is dropped silently: nothing in the intake has been admitted, so nothing about it, its
/// overflow included, may reach the device.
pub const MOBILE_WATCH_MAX_PENDING: usize = 1024;

/// One thing a notification invalidates, and why.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Invalidation {
    pub collection: Collection,
    pub reason: &'static str,
}

/// What one run notification invalidates. Empty: nothing a phone reads changed.
pub fn invalidations_for(notification: &DaemonNotification) -> &'static [Invalidation] {
    const CHANGED: &str = "changed";
    const RUNS: Invalidation = Invalidation {
        collection: Collection::Runs,
        reason: CHANGED,
    };
    const ATTENTION: Invalidation = Invalidation {
        collection: Collection::Attention,
        reason: CHANGED,
    };
    match notification.method {
        NotificationMethod::RunChanged => &[RUNS, ATTENTION],
        NotificationMethod::StepChanged => &[RUNS],
        NotificationMethod::InputOpened | NotificationMethod::InputAnswered => &[ATTENTION],
        NotificationMethod::InputInvalidated => &[Invalidation {
            collection: Collection::Attention,
            reason: "live-expired",
        }],
        NotificationMethod::EventAppended => {
            let event = notification.params.get("event");
            let kind = event.and_then(|event| event.get("type")).and_then(Json::as_str);
            if kind.is_some_and(artifact_event) { &[RUNS] } else { &[] }
        }
        _ => &[],
    }
}

/// The Authorizer's per-notification check for a device.
#[async_trait(?Send)]
pub trait MobileInvalidationCheck {
    async fn allows_mobile_invalidation(&self, principal: &Principal, method: &str, params: &Json) -> Result<bool>;
}

#[async_trait(?Send)]
impl MobileInvalidationCheck for Authorizer {
    async fn allows_mobile_invalidation(&self, principal: &Principal, method: &str, params: &Json) -> Result<bool> {
        Authorizer::allows_mobile_invalidation(self, principal, method, params).await
    }
}

/// Why a feed ended itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MobileWatchEnd {
    /// The device may no longer read.
    Forbidden,
    /// A change could not be decided.
    Failed,
}

pub struct MobileWatchOptions {
    /// The engine's live feed. Nothing is replayed: a phone reads its snapshot after it watches.
    pub source: Rc<dyn SubscriptionSource>,
    pub live_inputs: Option<Rc<dyn LiveInputChangeSource>>,
    /// The device as it is now. Fails once it may no longer read.
    pub authority: Rc<dyn MobileReadAuthority>,
    pub check: Rc<dyn MobileInvalidationCheck>,
    /// Where frames go. The socket writes them; a test collects them.
    pub send: Rc<dyn Fn(NotificationMessage)>,
    /// Called once, when the feed ended itself. Either way the socket closes, so the phone reconnects
    /// and rereads rather than trusting a feed that dropped something.
    pub on_ended: Rc<dyn Fn(MobileWatchEnd)>,
    /// Default `MOBILE_INVALIDATION_INTERVAL_MS`.
    pub interval_ms: Option<i64>,
}

/// A run in a pending entry, and the check it must pass first.
#[derive(Clone, Debug)]
struct Run {
    id: String,
    method: NotificationMethod,
}

/// One collection and run waiting for its check, everything for it folded in.
#[derive(Clone, Debug)]
struct Pending {
    collection: Collection,
    /// Absent for a whole collection or the session: no run in it to check.
    run: Option<Run>,
    seq: Option<i64>,
    reason: &'static str,
}

/// A collection, and the run or all of it.
type Key = (Collection, Option<String>);

impl Pending {
    fn key(&self) -> Key {
        (self.collection, self.run.as_ref().map(|run| run.id.clone()))
    }
}

/// An open window: this collection and run were announced less than an interval ago.
struct Held {
    /// What arrived inside the window, to send when it closes.
    pending: Option<Pending>,
    _timer: Timer,
}

/// The feed of one device. Dropping it stops it.
pub struct MobileWatch(Rc<Feed>);

struct Feed {
    options: MobileWatchOptions,
    held: RefCell<IndexMap<Key, Held>>,
    attached: RefCell<Vec<Subscription>>,
    viewer: RefCell<Option<Rc<MobileViewer>>>,
    /// Heard and not yet checked, by collection and run, in arrival order. Bounded; never seen.
    intake: RefCell<IndexMap<Key, Pending>>,
    /// Follow-ups of windows that closed: admitted once, waiting to be checked again before they are
    /// sent. At most one per window that was open, so bounded by [`MOBILE_WATCH_MAX_KEYS`].
    rechecks: RefCell<IndexMap<Key, Pending>>,
    /// Intake entries dropped because the intake was full. Diagnostics only; never sent.
    dropped: Cell<u64>,
    /// The one drain deciding pending entries, while it runs: one check in flight at a time.
    draining: RefCell<Option<Promise<()>>>,
    stopped: Cell<bool>,
}

impl Drop for MobileWatch {
    fn drop(&mut self) {
        self.stop();
    }
}

impl MobileWatch {
    pub fn new(options: MobileWatchOptions) -> Self {
        MobileWatch(Rc::new(Feed {
            options,
            held: RefCell::default(),
            attached: RefCell::default(),
            viewer: RefCell::default(),
            intake: RefCell::default(),
            rechecks: RefCell::default(),
            dropped: Cell::default(),
            draining: RefCell::default(),
            stopped: Cell::default(),
        }))
    }

    /// Attach to the feed. Synchronous: when this returns, every later change is heard, which is what
    /// lets `mobile.watch` answer and a snapshot read after it miss nothing.
    pub fn start(&self, viewer: MobileViewer) {
        let options = &self.0.options;
        self.0.viewer.replace(Some(Rc::new(viewer)));
        let feed = Rc::downgrade(&self.0);
        let events = options.source.subscribe(
            Rc::new(move |event| {
                if let Some(feed) = feed.upgrade() {
                    feed.hear(|| notifications_for(&public_event(event), ""));
                }
            }),
            None,
        );
        self.0.attached.borrow_mut().push(events);
        if let Some(live) = &options.live_inputs {
            let feed = Rc::downgrade(&self.0);
            let lapsed = live.on_invalidated(Box::new(move |target| {
                if let Some(feed) = feed.upgrade() {
                    feed.hear(|| {
                        let params = to_value(&live_input_invalidated(target, "", None));
                        vec![DaemonNotification::new(NotificationMethod::InputInvalidated, params)]
                    });
                }
            }));
            self.0.attached.borrow_mut().push(lapsed);
        }
    }

    /// Detach and drop whatever is held. Safe to call twice.
    pub fn stop(&self) {
        self.0.stop();
    }

    /// Re-read the device's authority without waiting for a change: the socket calls this on its
    /// revalidation timer, so a revoked enrollment ends an idle feed too, and a changed policy is
    /// announced while nothing else moves.
    pub fn check(&self) {
        self.0.current();
    }

    /// Everything heard so far has been sent or dropped. For tests.
    pub async fn settled(&self) {
        loop {
            let draining = self.0.draining.borrow().clone();
            let Some(draining) = draining else { return };
            draining.await;
        }
    }

    /// Intake entries waiting for their first check now. For tests: never above
    /// [`MOBILE_WATCH_MAX_PENDING`].
    pub fn backlog(&self) -> usize {
        self.0.intake.borrow().len()
    }

    /// Admitted follow-ups waiting to be checked again before they are sent. For tests.
    pub fn rechecking(&self) -> usize {
        self.0.rechecks.borrow().len()
    }

    /// Intake entries dropped because the intake was full. For diagnostics; the device never learns it.
    pub fn unheard(&self) -> u64 {
        self.0.dropped.get()
    }

    /// The timers it holds now: one for each open window.
    #[cfg(test)]
    fn timers(&self) -> usize {
        self.0.held.borrow().len()
    }
}

impl Feed {
    fn stop(&self) {
        if self.stopped.replace(true) {
            return;
        }
        // Taken out first: ending a subscription runs its source's code.
        drop(self.attached.take());
        drop(self.held.take());
        // A check in flight finds the feed stopped when it returns, and sends nothing.
        self.intake.take();
        self.rechecks.take();
    }

    /// A source event, synchronously: what it invalidates, folded into the bounded intake. Nothing
    /// waits on a check here, so however slow the Authorizer is, one event costs at most one pending
    /// entry per collection it touches.
    fn hear(self: &Rc<Self>, notifications: impl FnOnce() -> Vec<DaemonNotification>) {
        if self.stopped.get() {
            return;
        }
        for notification in notifications() {
            let params = &notification.params;
            let Some(run_id) = params.get("runId").and_then(Json::as_str) else {
                continue;
            };
            let seq = params.get("seq").and_then(Json::as_i64);
            let seq = seq.filter(|seq| (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(seq));
            for target in invalidations_for(&notification) {
                self.take(Pending {
                    collection: target.collection,
                    run: Some(Run {
                        id: run_id.to_owned(),
                        method: notification.method,
                    }),
                    seq,
                    reason: target.reason,
                });
            }
        }
        self.drain();
    }

    /// Fold one unchecked entry into the intake, or drop it when the intake is full. The drop is
    /// silent: whether the device could have read it is not known yet, so it must not be told.
    fn take(&self, next: Pending) {
        let mut intake = self.intake.borrow_mut();
        let key = next.key();
        if let Some(prior) = intake.get_mut(&key) {
            prior.fold(next);
        } else if intake.len() >= MOBILE_WATCH_MAX_PENDING {
            self.dropped.set(self.dropped.get() + 1);
        } else {
            intake.insert(key, next);
        }
    }

    /// Start the one drain if none runs. Its first entry is taken in this turn, with the authority it
    /// is put to the check under.
    fn drain(self: &Rc<Self>) {
        if self.draining.borrow().is_some() || self.stopped.get() {
            return;
        }
        let Some(first) = self.next() else { return };
        let feed = self.clone();
        self.draining.replace(Some(Promise::spawn(async move {
            if caught(feed.decide_all(first)).await.is_err() {
                feed.end(MobileWatchEnd::Failed);
            }
            // In the turn the last entry was decided in, so a change heard after it starts a drain.
            feed.draining.take();
        })));
    }

    /// The next entry to decide, and the device as last seen.
    fn next(&self) -> Option<(Pending, Rc<MobileViewer>)> {
        let before = self.viewer.borrow().clone()?;
        // Admitted work first: a follow-up never waits behind a backlog of unchecked runs.
        let recheck = self.rechecks.borrow_mut().shift_remove_index(0);
        let entry = recheck.or_else(|| self.intake.borrow_mut().shift_remove_index(0));
        entry.map(|(_, entry)| (entry, before))
    }

    async fn decide_all(self: &Rc<Self>, first: (Pending, Rc<MobileViewer>)) -> Result<()> {
        let mut next = Some(first);
        while let Some((entry, before)) = next {
            self.decide(entry, &before).await?;
            next = if self.stopped.get() { None } else { self.next() };
        }
        Ok(())
    }

    /// One entry: put to the check under the authority last seen, then, once admitted, the device is
    /// read as it stands now and the entry is sent or folded into its window. A refused entry returns
    /// before that read, so it changes nothing the device can observe.
    async fn decide(self: &Rc<Self>, entry: Pending, before: &Rc<MobileViewer>) -> Result<()> {
        if self.stopped.get() {
            return Ok(());
        }
        if let Some(run) = &entry.run {
            let params = json!({ "runId": run.id });
            let check = &self.options.check;
            let allowed = check
                .allows_mobile_invalidation(&before.principal, run.method.as_str(), &params)
                .await?;
            if self.stopped.get() || !allowed {
                return Ok(());
            }
        }
        // Admitted. The device may have been revoked, or its scope moved, since that authority was
        // seen (or while the check ran).
        let Some(after) = self.current() else { return Ok(()) };
        // Decided under a scope that no longer holds: the session invalidation `current` offered (now
        // or earlier) makes the phone reread everything, and this one is not sent.
        if Rc::ptr_eq(&after, before) {
            self.offer(entry);
        }
        Ok(())
    }

    /// The device as it is now, or `None` once the feed has ended. A device whose scope, policy or
    /// credential expiry moved since the last look is told to reread its session.
    fn current(self: &Rc<Self>) -> Option<Rc<MobileViewer>> {
        if self.stopped.get() {
            return None;
        }
        let Ok(latest) = self.options.authority.current() else {
            self.end(MobileWatchEnd::Forbidden);
            return None;
        };
        let held = self.viewer.borrow().clone();
        if let Some(held) = held.as_ref().filter(|held| same_authority(held, &latest)) {
            return Some(held.clone());
        }
        let latest = Rc::new(latest);
        self.viewer.replace(Some(latest.clone()));
        if held.is_some() {
            self.offer(Pending {
                collection: Collection::Session,
                run: None,
                seq: None,
                reason: "policy",
            });
        }
        Some(latest)
    }

    fn end(&self, reason: MobileWatchEnd) {
        if self.stopped.get() {
            return;
        }
        self.stop();
        (self.options.on_ended)(reason);
    }

    /// Send now when this collection and run have no open window; otherwise fold into it.
    fn offer(self: &Rc<Self>, mut next: Pending) {
        if self.stopped.get() {
            return;
        }
        {
            let mut held = self.held.borrow_mut();
            let of_a_run = |(collection, run): &&Key| *collection == next.collection && run.is_some();
            if next.run.is_some()
                && !held.contains_key(&next.key())
                && held.keys().filter(of_a_run).count() >= MOBILE_WATCH_MAX_KEYS
            {
                // Too many runs moving at once to track each: reread the collection instead.
                next.run = None;
                next.seq = None;
            }
            if let Some(entry) = held.get_mut(&next.key()) {
                // The check it waits for is the latest one's.
                match &mut entry.pending {
                    Some(prior) => prior.fold(next),
                    empty => *empty = Some(next),
                }
                return;
            }
        }
        self.emit(&next);
        let key = next.key();
        let (feed, closing) = (Rc::downgrade(self), key.clone());
        let interval = self.options.interval_ms.unwrap_or(MOBILE_INVALIDATION_INTERVAL_MS);
        let close = move || {
            if let Some(feed) = feed.upgrade() {
                feed.close(&closing);
            }
        };
        let window = Held {
            pending: None,
            _timer: set_timeout(close, interval as f64),
        };
        self.held.borrow_mut().insert(key, window);
    }

    /// A window closed: forget it, and send what was folded into it, authorized again.
    fn close(self: &Rc<Self>, key: &Key) {
        let entry = self.held.borrow_mut().shift_remove(key);
        let Some(next) = entry.and_then(|entry| entry.pending) else {
            return;
        };
        // Up to a window old: the run may have left the device's scope since it was decided, so it
        // waits for its check again. It was admitted once, so it waits in its own lane, which the
        // intake's bound (and so unrelated activity) never touches.
        match self.rechecks.borrow_mut().entry(key.clone()) {
            indexmap::map::Entry::Occupied(mut prior) => prior.get_mut().fold(next),
            indexmap::map::Entry::Vacant(place) => {
                place.insert(next);
            }
        }
        self.drain();
    }

    fn emit(&self, next: &Pending) {
        let params = MobileInvalidatedParams {
            collection: next.collection,
            run_id: next.run.as_ref().map(|run| run.id.clone()),
            seq: next.seq.filter(|_| next.run.is_some()),
            reason: next.reason.to_owned(),
        };
        // The contract's own schema is the last word, as it is for a packet.
        if let Ok(params) = parse_mobile_invalidated(&to_value(&params)) {
            (self.options.send)(NotificationMessage {
                method: MOBILE_INVALIDATED.to_owned(),
                params: Some(params),
            });
        }
    }
}

impl Pending {
    /// Two pending entries for one collection and run, as one.
    fn fold(&mut self, next: Pending) {
        // The highest position seen. The first reason held is kept, unless a plain change joins a
        // narrower one.
        self.seq = self.seq.max(next.seq);
        if self.reason != next.reason {
            self.reason = "changed";
        }
        self.run = next.run.or(self.run.take());
    }
}

/// Whether two looks at a device show the same authority: who, which credential, what it may see.
fn same_authority(a: &MobileViewer, b: &MobileViewer) -> bool {
    a.principal.id == b.principal.id
        && a.principal.credential_id == b.principal.credential_id
        && a.enrollment_id == b.enrollment_id
        && a.policy_revision == b.policy_revision
        && a.artifact_bodies == b.artifact_bodies
        && a.credential_expires_at == b.credential_expires_at
        && a.principal.scope == b.principal.scope
}
