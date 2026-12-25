//! packages/daemon/src/dashboard/invalidations.ts
//!
//! The dashboard's invalidations (#2007, protocol 2.94, docs/adr/0015-daemon-dashboard.md): who is
//! told that something they read went stale, and when.
//!
//! A watcher is one caller that asked to hear `dashboard.invalidated`: a bearer connection that
//! called `dashboard.watch` on `/socket`, or a browser session's event stream. This module is the
//! one place that decides what each is sent. It owns no connection: a transport hands it a
//! [`WatchSubscriber`] (how to read the caller's credential now, and where a frame goes) and
//! closes the [`DashboardWatch`] it gets back when its connection ends.
//!
//! The rules it holds:
//!
//! - **An invalidation names what to reread and carries nothing of it.** A frame is built here
//!   from a collection name, a run id and that run's event position, and sealed with the
//!   contract's schema before it is sent. No field of the event that caused it is kept: not its
//!   type, its status, its payload or its time.
//! - **Derived from the notifications a `subscribe` already sends**, and under their check. An
//!   event becomes the same `run.changed`, `step.changed`, `input.opened` or `input.answered`
//!   `notifications_for` makes of it; a lapsed live ask is `input.invalidated`; an agent's health is
//!   `agent.changed`. Each is put to `Authorizer::allows_notification` as this watcher, so a change
//!   to a run reaches only a caller whose own reads show that run, and an agent's only one that
//!   holds `agents.read`. [`invalidation_sources`] says which collections each names.
//! - **Checked before it is held, and again before it is sent.** A change is put to the check
//!   under the grants its watch was opened with before the watcher holds anything of it
//!   (`Watcher::admit`), and a change that check refuses leaves nothing behind for that
//!   watcher: no entry, no count toward a limit, no timer, no read of its credential, no frame. So
//!   what a watcher holds, and what can end its watch, is only ever work its own reads show. The
//!   same check is made again when a frame is due, for the caller as it then stands, so it is
//!   still the last thing before the frame.
//! - **The caller is read again before every frame.** Its credential, then its grants: a
//!   credential that is revoked or expired sends nothing more (the transport closes), and one
//!   whose permissions or scope changed, narrower or wider, gets one `session` invalidation and
//!   the watch ends. A transport asks the same of an idle watch on its revalidation interval
//!   ([`DashboardWatch::check`]); a change the watcher may not hear is never a reason to read
//!   its caller.
//! - **Coalesced, and bounded by what the caller may see.** One run's changes are released at most
//!   once a second ([`ChangeCoalescer`]), so a burst costs two frames for that run. A
//!   collection that takes no run (`overview`, `agents`) is sent at most once a second however
//!   many runs caused it. A watcher holds admitted changes for at most `max_pending_runs` runs; past
//!   that it gets one `session` invalidation with `overflow` and the watch ends, because a dropped
//!   change the caller may see cannot be made up for. Changes it may not see are never counted. A
//!   watcher whose connection has stopped reading ends the same way, so its frames do not pile up
//!   in memory. Watchers are counted, per credential and in all, and one past either limit is
//!   refused.
//! - **What nobody has been asked about yet is held once, for the daemon.** A change waits in one
//!   intake, by run, until every watcher has been put to the check for it. The intake belongs to
//!   no watcher and is bounded on its own (`max_intake_runs`). A run past that bound is put to
//!   nobody: no watcher is sent a frame for it and no watch ends, so no watch shows that the
//!   intake filled or how busy the rest of the daemon is. What that costs is the change itself,
//!   for every watcher alike; [`DashboardInvalidations::unheard`] counts them.
//! - **Only what the caller can reread.** A transport that reaches only some of the dashboard's
//!   reads says which collections those are ([`WatchSubscriber::collections`]); a browser
//!   session's are the ones its rpc allowlist reads. A collection outside them is dropped before
//!   anything is held: a change that names no collection the caller can reread is not checked,
//!   held or counted, and a caller that can reread no collection by run holds nothing by run, so
//!   no number of runs fills its watch. `session` is the watch's own ending and is always sent.
//! - **Nothing is replayed and nothing ticks.** A watcher hears what happens while it watches.
//!   A state only the clock changes (a lapsed lease, a stale host metric) is no event, so it is no
//!   invalidation: a timer here only ever releases a change that was already held.
//! - **One listener on each source**, attached while there is a watcher and detached with the
//!   last one. A daemon nobody watches does no work per event.
//! - **A hub's members (`fleet`, #2012) are announced by what each watcher sees of them.** A hub
//!   tells this module a member's id when anything about it moved ([`WatchFleetSource`]). Each
//!   watcher that can reread `fleet` compares what it sees of that member, under the grants its
//!   watch was opened with and without times, with what it saw before, and is sent
//!   `{ collection: "fleet", daemon }` only when that moved: a change confined to a part it may not
//!   read sends it nothing, and a caller whose scope is restricted, who sees no member, is never
//!   sent one. The same watchers are what the hub counts as someone watching the fleet.

#[cfg(test)]
#[path = "invalidations_test.rs"]
mod tests;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_auth::Authorizer;
use orrery_auth::principal::{Principal, is_unrestricted};
use orrery_base::{Json, Result, Subscription, json};
use orrery_control::live_input_notifications::LiveInputChangeSource;
use orrery_js::json::to_value;
use orrery_model::{OrreryEvent, OrreryEventPayload as Payload};
use orrery_protocol::dashboard::DASHBOARD_INVALIDATED_PARAMS_SCHEMA;
use orrery_protocol::{
    DASHBOARD_FLEET_MAX_MEMBERS, DASHBOARD_INVALIDATION_INTERVAL_MS, DashboardInvalidatedParams, DashboardWatchResult,
    NotificationMethod,
};
use orrery_reads::agent_model::AgentModel;
use orrery_reads::read_projections::ChangeCoalescer;

use crate::timers::{Monotonic, Timer, set_timeout};

/// What an invalidation can name (`DASHBOARD_COLLECTIONS`).
pub use orrery_protocol::DashboardInvalidatedParamsCollection as DashboardCollection;
/// Why, as a fixed word (`DASHBOARD_INVALIDATION_REASONS`).
pub use orrery_protocol::DashboardInvalidatedParamsReason as DashboardInvalidationReason;
/// Which limit refused a watch. The hub answers `credential` or `daemon`; the event streams add
/// `session`.
pub use orrery_protocol::DashboardWatchLimitDetailsLimit as WatchRefusal;

/// The collections each source notification makes stale; none for a notification that is no source.
/// A run's status is counted in the overview, listed in runs, and a failed run is an attention row;
/// a step moves the run's row, the session slots the overview counts and the steps in progress on
/// an agent; an ask is an attention row and the overview's waiting count; an agent's health is its
/// row and the overview's count.
pub fn invalidation_sources(method: NotificationMethod) -> &'static [DashboardCollection] {
    use DashboardCollection::{Agents, Attention, Overview, Runs};
    match method {
        NotificationMethod::RunChanged => &[Overview, Runs, Attention],
        NotificationMethod::StepChanged => &[Overview, Runs, Agents],
        NotificationMethod::InputOpened | NotificationMethod::InputAnswered | NotificationMethod::InputInvalidated => {
            &[Overview, Attention]
        }
        NotificationMethod::AgentChanged => &[Overview, Agents],
        _ => &[],
    }
}

/// The folded notification `notifications_for` makes of `event`, if any: the raw `event.appended`
/// beside it names no collection, and agent output, the one event that arrives hundreds a second,
/// makes none.
fn source_of(event: &OrreryEvent) -> Option<NotificationMethod> {
    match &event.payload {
        Payload::RunCreated(_)
        | Payload::RunStarted(_)
        | Payload::RunResumed(_)
        | Payload::RunPaused(_)
        | Payload::RunCompleted(_)
        | Payload::RunFailed(_)
        | Payload::RunCancelled(_) => Some(NotificationMethod::RunChanged),
        Payload::StepScheduled(_)
        | Payload::StepStarted(_)
        | Payload::StepWaiting(_)
        | Payload::StepCompleted(_)
        | Payload::StepFailed(_)
        | Payload::StepCancelled(_)
        | Payload::StepSkipped(_) => Some(NotificationMethod::StepChanged),
        Payload::RevisionRecorded(recorded) if recorded.decision.is_some() => Some(NotificationMethod::InputAnswered),
        Payload::ContinuationRecorded(recorded) if recorded.decision.is_some() => {
            Some(NotificationMethod::InputAnswered)
        }
        Payload::HumanRequested(_) => Some(NotificationMethod::InputOpened),
        Payload::HumanAnswered(_) => Some(NotificationMethod::InputAnswered),
        _ => None,
    }
}

/// The collections an invalidation can narrow to one run (`DASHBOARD_RUN_COLLECTIONS`).
fn takes_run(collection: DashboardCollection) -> bool {
    matches!(collection, DashboardCollection::Runs | DashboardCollection::Attention)
}

/// The collections a daemon that reads no member announces: every one but `fleet`, which a hub adds.
pub const DASHBOARD_ANNOUNCED_COLLECTIONS: [DashboardCollection; 5] = [
    DashboardCollection::Overview,
    DashboardCollection::Runs,
    DashboardCollection::Attention,
    DashboardCollection::Agents,
    DashboardCollection::Session,
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DashboardWatchLimits {
    /// Watchers on this daemon, over every transport.
    pub max_watchers: usize,
    /// Watchers made from one credential, over every transport.
    pub max_per_credential: usize,
    /// Runs whose admitted changes one watcher holds, or remembers having announced, inside one
    /// interval. Only changes that passed this watcher's check are counted.
    pub max_pending_runs: usize,
    /// Runs whose changes wait, for the whole daemon, to be put to the watchers' checks. A run past
    /// it is put to nobody; no watch is told and none ends.
    pub max_intake_runs: usize,
    /// At most one invalidation for one collection and one run in this long.
    pub interval_ms: i64,
}

/// 128 watchers a daemon (32 browser sessions of 4 streams each is 128), 16 a credential, admitted
/// changes for 256 runs held per watcher, and 4096 runs waiting to be checked: 16 times what one
/// watcher holds. A check after a run's first is answered from memory, so the intake holds the runs
/// that changed inside one turn of the loop or one read of a run's log.
pub const DASHBOARD_WATCH_LIMITS: DashboardWatchLimits = DashboardWatchLimits {
    max_watchers: 128,
    max_per_credential: 16,
    max_pending_runs: 256,
    max_intake_runs: 4096,
    interval_ms: DASHBOARD_INVALIDATION_INTERVAL_MS,
};

/// Unsent bytes on a watcher's connection past which its watch ends instead of queueing more.
pub const WATCH_CONGESTED_BYTES: usize = 1024 * 1024;

/// The event feed: `Orchestrator::subscribe`, store-wide.
pub trait WatchEventSource {
    fn subscribe(&self, listener: Rc<dyn Fn(&OrreryEvent)>) -> Subscription;
}
/// Agent health changes: `AgentModel::on_change`. Nothing of the change is read.
pub trait WatchAgentSource {
    fn on_change(&self, listener: Rc<dyn Fn()>) -> Subscription;
}

impl WatchAgentSource for AgentModel {
    fn on_change(&self, listener: Rc<dyn Fn()>) -> Subscription {
        AgentModel::on_change(self, move |_| listener())
    }
}

/// Live asks that lapsed: `LiveHumanInput::on_invalidated`. Only the run id is read.
pub trait WatchLiveInputSource {
    fn on_invalidated(&self, listener: Rc<dyn Fn(&str)>) -> Subscription;
}

impl WatchLiveInputSource for Rc<dyn LiveInputChangeSource> {
    fn on_invalidated(&self, listener: Rc<dyn Fn(&str)>) -> Subscription {
        LiveInputChangeSource::on_invalidated(&**self, Box::new(move |target| listener(&target.run_id)))
    }
}

/// A hub's members: `DashboardHub` with the facade's view of a member.
pub trait WatchFleetSource {
    /// Hear the id of a member that changed in any way. Nothing of the change is read here.
    fn on_change(&self, listener: Rc<dyn Fn(&str)>) -> Subscription;
    /// The members' ids.
    fn ids(&self) -> Vec<String>;
    /// What `principal` sees of member `id` that a reread could show changed, as a value compared
    /// for equality only: its state, why, its release and the parts of its overview it holds the
    /// grants for, without times. Never sent anywhere.
    fn seen(&self, principal: &Principal, id: &str) -> Result<String>;
    /// Count one watch of the fleet, so members are read at the watched interval. Answers its
    /// release.
    fn watch(&self) -> Subscription;
}

/// The per-notification check: `Authorizer::allows_notification`.
#[async_trait(?Send)]
pub trait WatchAuthorizer {
    async fn allows_notification(&self, principal: &Principal, method: &str, params: &Json) -> Result<bool>;
}

#[async_trait(?Send)]
impl WatchAuthorizer for Authorizer {
    async fn allows_notification(&self, principal: &Principal, method: &str, params: &Json) -> Result<bool> {
        Authorizer::allows_notification(self, principal, method, params).await
    }
}

pub struct DashboardInvalidationsOptions {
    /// The engine feed. Without it no run, step or ask is announced.
    pub source: Option<Rc<dyn WatchEventSource>>,
    pub agents: Option<Rc<dyn WatchAgentSource>>,
    pub live_inputs: Option<Rc<dyn WatchLiveInputSource>>,
    /// A hub's members. Present only on a hub: a standalone daemon never announces `fleet`.
    pub fleet: Option<Rc<dyn WatchFleetSource>>,
    pub authorizer: Rc<dyn WatchAuthorizer>,
    pub limits: DashboardWatchLimits,
}

/// One caller that hears invalidations, as its transport describes it.
pub trait WatchSubscriber {
    /// The credential the caller was made from: what the per-credential limit counts.
    fn credential_id(&self) -> &str;
    /// The caller as its credential stands now, read again before every frame. `None` once the
    /// credential (or the session over it) is no longer good: the watch closes and sends nothing,
    /// and ending the connection is the transport's own business.
    fn current(&self) -> Option<Rc<Principal>>;
    /// The collections this caller can reread, when its transport reaches only some of the
    /// dashboard's reads. An invalidation of any other collection is never made for it: nothing of
    /// such a change is held, counted or sent. `session` frames, which end the watch, are sent
    /// whatever this holds. `None`: every collection, as for a bearer connection, which reaches
    /// every read its grants allow.
    fn collections(&self) -> Option<&[DashboardCollection]> {
        None
    }
    /// Write one invalidation. A connection that cannot be written to is closing; its transport
    /// ends the watch.
    fn send(&self, params: &DashboardInvalidatedParams);
    /// Whether the connection already holds more unsent bytes than it may
    /// ([`WATCH_CONGESTED_BYTES`]): its reader has stopped reading. Asked before every frame; a
    /// watch that is congested gets its last frame (`session`, `overflow`) and ends, so a reader
    /// that is gone costs one more frame and no more.
    fn congested(&self) -> bool {
        false
    }
    /// The daemon ended the watch and has sent its last frame (`session`, with this reason, which
    /// is never `changed`). Not called when the transport closes the watch itself.
    fn ended(&self, reason: DashboardInvalidationReason) {
        let _ = reason;
    }
}

/// A watcher's handle: the transport closes it when its connection ends.
#[derive(Clone)]
pub struct DashboardWatch(Rc<Watcher>);

impl DashboardWatch {
    pub fn closed(&self) -> bool {
        self.0.closed.get()
    }

    /// Read the caller now, as before a frame, though none is due: `false` once the watch has ended
    /// because the credential is gone or its grants changed. A transport calls it on its own
    /// revalidation interval, so an idle watch does not outlive the grants it was opened under.
    pub fn check(&self) -> bool {
        self.0.standing().is_some()
    }

    /// Stop. Nothing more is sent, and nothing held is flushed. Safe to call twice.
    pub fn close(&self) {
        self.0.close();
    }
}

/// What a caller is, for telling whether its grants moved: the facade's own definition of authority.
pub(crate) fn grants_of(principal: &Principal) -> String {
    let mut permissions: Vec<&str> = principal.permissions.iter().map(|held| held.as_str()).collect();
    permissions.sort_unstable();
    orrery_js::json::stringify(&(&principal.id, &principal.credential_id, &principal.scope, permissions))
}

/// Each source notification seen, and the highest event position it was seen at.
type Methods = IndexMap<NotificationMethod, Option<i64>>;

/// One source's changes, held: which notifications, and the run's latest position for each.
struct Held {
    /// The run the notifications are about. `None` for the agent registry.
    run_id: Option<String>,
    methods: Methods,
}

/// The later of two positions, either of which may be unknown.
fn later<K: std::hash::Hash + Eq>(positions: &mut IndexMap<K, Option<i64>>, key: K, seq: Option<i64>) {
    let at = positions.entry(key).or_default();
    *at = (*at).max(seq);
}

const AGENTS_KEY: &str = "agents";
fn run_key(run_id: &str) -> String {
    format!("run:{run_id}")
}

struct Watcher {
    subscriber: Rc<dyn WatchSubscriber>,
    /// The caller as the watch was opened: the grants the watch is held to until it ends.
    opened: Rc<Principal>,
    hub: Weak<Hub>,
    authorizer: Rc<dyn WatchAuthorizer>,
    clock: Monotonic,
    fleet: Option<Rc<dyn WatchFleetSource>>,
    closed: Cell<bool>,
    /// Changes that passed this caller's check, by source: one entry a run, one for the agent
    /// registry. They are checked again when they are due.
    changes: RefCell<ChangeCoalescer<Held>>,
    /// Authorized invalidations of a collection that takes no run, held to their own interval.
    whole: RefCell<ChangeCoalescer<DashboardCollection>>,
    grants: String,
    /// Whether the caller can reread any collection by run. Without one, nothing is held by run.
    by_run: bool,
    /// Members whose change this caller may hear, held to their own interval.
    members: RefCell<ChangeCoalescer<()>>,
    /// What this caller saw of each member when it last moved, under the grants the watch was
    /// opened with.
    seen: RefCell<HashMap<String, String>>,
    /// The release of this watch's count on the hub, when it hears the fleet.
    unwatch_fleet: RefCell<Option<Subscription>>,
    pumping: Cell<bool>,
    timer: RefCell<Option<Timer>>,
}

/// Whether an invalidation of `collection` is one `subscriber` can act on.
fn sends(subscriber: &dyn WatchSubscriber, collection: DashboardCollection) -> bool {
    // What a watch may be sent does not move while it is open.
    subscriber
        .collections()
        .is_none_or(|collections| collections.contains(&collection))
}

impl Watcher {
    fn open(hub: &Rc<Hub>, subscriber: Rc<dyn WatchSubscriber>, opened: Rc<Principal>) -> Rc<Self> {
        let interval = hub.opts.limits.interval_ms as f64;
        let by_run = [DashboardCollection::Runs, DashboardCollection::Attention]
            .into_iter()
            .any(|collection| sends(&*subscriber, collection));
        let watcher = Watcher {
            grants: grants_of(&opened),
            by_run,
            changes: RefCell::new(ChangeCoalescer::new(
                interval,
                hub.opts.limits.max_pending_runs,
                |held: &mut Held, next| {
                    for (method, seq) in next.methods {
                        later(&mut held.methods, method, seq);
                    }
                },
            )),
            whole: RefCell::new(ChangeCoalescer::new(
                interval,
                DASHBOARD_ANNOUNCED_COLLECTIONS.len(),
                |_, _| {},
            )),
            members: RefCell::new(ChangeCoalescer::new(
                interval,
                DASHBOARD_FLEET_MAX_MEMBERS as usize,
                |(), ()| {},
            )),
            subscriber,
            opened,
            hub: Rc::downgrade(hub),
            authorizer: hub.opts.authorizer.clone(),
            clock: hub.clock,
            fleet: hub.opts.fleet.clone(),
            closed: Cell::new(false),
            seen: RefCell::default(),
            unwatch_fleet: RefCell::default(),
            pumping: Cell::new(false),
            timer: RefCell::default(),
        };
        // Only a caller that can reread the fleet and sees members at all: a restricted scope sees
        // every member as `forbidden`, always, so nothing about one could be news to it.
        if let Some(fleet) = &watcher.fleet
            && watcher.sends(DashboardCollection::Fleet)
            && is_unrestricted(&watcher.opened.scope)
        {
            for id in fleet.ids() {
                let now = watcher.look(&**fleet, &id);
                watcher.seen.borrow_mut().insert(id, now);
            }
            let watching = fleet.watch();
            *watcher.unwatch_fleet.borrow_mut() = Some(watching);
        }
        Rc::new(watcher)
    }

    /// What this caller sees of member `id`, under the grants the watch was opened with.
    fn look(&self, fleet: &dyn WatchFleetSource, id: &str) -> String {
        fleet.seen(&self.opened, id).unwrap_or_default()
    }

    /// Member `id` changed. Held for this caller only when what it sees of the member moved; the
    /// caller is read, as before any frame, only when the frame is due.
    fn admit_member(self: &Rc<Self>, id: &str) {
        let Some(fleet) = &self.fleet else { return };
        if self.closed.get() || self.unwatch_fleet.borrow().is_none() {
            return;
        }
        let now = self.look(&**fleet, id);
        if self.seen.borrow().get(id) == Some(&now) {
            return;
        }
        self.seen.borrow_mut().insert(id.to_owned(), now);
        // One entry a member, and at most as many members as a hub reads: never full.
        self.members.borrow_mut().offer(id, (), self.clock.now());
        self.pump();
    }

    /// Put one source's changes to this caller, and hold the ones it may hear.
    ///
    /// Each notification is checked under the grants the watch was opened with, which are the only
    /// grants it ever sends under: a caller whose grants have moved since is ended before its next
    /// frame. Nothing is read of the caller here, so a change it may not hear costs it one check
    /// and leaves no trace: nothing is held, counted, timed or sent. Only a change that passed takes
    /// room, so only those can fill the watcher and end it with `overflow`.
    ///
    /// What the caller cannot reread is dropped first. A notification that names no collection it
    /// can reread is not even checked. A caller that can reread none by run is held nothing by run:
    /// what passes its check goes straight to the whole collections it names, one entry a
    /// collection, so however many runs change there is nothing to fill.
    async fn admit(self: &Rc<Self>, source: &Held) {
        let run_id = source.run_id.as_deref();
        let key = run_id.map_or_else(|| AGENTS_KEY.to_owned(), run_key);
        let mut admitted = false;
        for (&method, &seq) in &source.methods {
            if self.closed.get() {
                return;
            }
            let named = || {
                let named = invalidation_sources(method).iter().copied();
                named.filter(|collection| self.sends(*collection))
            };
            if named().next().is_none() {
                continue;
            }
            if !self.by_run {
                // Each is already due to be sent: this change adds nothing, whoever may see it.
                let held = |collection: DashboardCollection| self.whole.borrow().get(collection.as_str()).is_some();
                if named().all(held) {
                    continue;
                }
                let allowed = self.allows(&self.opened, method, run_id).await;
                if self.closed.get() {
                    return;
                }
                if !allowed {
                    continue;
                }
                // One entry a collection: never full.
                named().for_each(|collection| self.hold_whole(collection));
                admitted = true;
                continue;
            }
            // Held already inside this interval, so it passed: more of the same takes no room, and
            // the check before its frame is still to come.
            let passed = {
                let changes = self.changes.borrow();
                changes.get(&key).is_some_and(|held| held.methods.contains_key(&method))
            };
            if !passed {
                let allowed = self.allows(&self.opened, method, run_id).await;
                if self.closed.get() {
                    return;
                }
                if !allowed {
                    continue;
                }
            }
            let held = Held {
                run_id: source.run_id.clone(),
                methods: IndexMap::from([(method, seq)]),
            };
            let taken = self.changes.borrow_mut().offer(&key, held, self.clock.now());
            if !taken {
                // The caller is read before this frame as before any other.
                if self.standing().is_some() {
                    self.end(DashboardInvalidationReason::Overflow);
                }
                return;
            }
            admitted = true;
        }
        if admitted {
            self.pump();
        }
    }

    fn sends(&self, collection: DashboardCollection) -> bool {
        sends(&*self.subscriber, collection)
    }

    /// Whole collections share one interval across every run that names them.
    fn hold_whole(&self, collection: DashboardCollection) {
        let now = self.clock.now();
        self.whole.borrow_mut().offer(collection.as_str(), collection, now);
    }

    fn close(&self) {
        if self.closed.replace(true) {
            return;
        }
        self.timer.take();
        self.changes.borrow_mut().clear();
        self.whole.borrow_mut().clear();
        self.members.borrow_mut().clear();
        self.unwatch_fleet.take();
        if let Some(hub) = self.hub.upgrade() {
            hub.forget(self);
        }
    }

    /// The caller as it stands now, with the grants the watch was opened under; otherwise `None`,
    /// and the watch has ended.
    fn standing(&self) -> Option<Rc<Principal>> {
        if self.closed.get() {
            return None;
        }
        let principal = self.subscriber.current();
        // Reading the credential can end the connection, which closes this watch.
        if self.closed.get() {
            return None;
        }
        let Some(principal) = principal else {
            self.close();
            return None;
        };
        if grants_of(&principal) != self.grants {
            self.end(DashboardInvalidationReason::GrantChanged);
            return None;
        }
        Some(principal)
    }

    /// The last frame: `session`, saying why, and then nothing more.
    fn end(&self, reason: DashboardInvalidationReason) {
        if self.closed.get() {
            return;
        }
        let last = DashboardInvalidatedParams::new(DashboardCollection::Session, reason);
        self.send(&last);
        self.close();
        self.subscriber.ended(reason);
    }

    fn write(&self, params: DashboardInvalidatedParams) {
        if self.closed.get() {
            return;
        }
        if self.subscriber.congested() {
            return self.end(DashboardInvalidationReason::Overflow);
        }
        self.send(&params);
    }

    /// A frame that does not fit the contract is not sent.
    fn send(&self, params: &DashboardInvalidatedParams) {
        if DASHBOARD_INVALIDATED_PARAMS_SCHEMA.accepts(&to_value(params)) {
            self.subscriber.send(params);
        }
    }

    /// Release what is due. One pump runs at a time, so frames leave in the order their changes
    /// were taken; anything offered meanwhile is picked up by the loop or by the timer set at its
    /// end.
    fn pump(self: &Rc<Self>) {
        if self.pumping.get() || self.closed.get() {
            return;
        }
        self.pumping.set(true);
        let me = self.clone();
        orrery_base::spawn(async move {
            let standing = me.release().await;
            me.pumping.set(false);
            if standing {
                me.arm();
            }
        });
    }

    /// Whether the watch still stands once everything due has been sent.
    async fn release(&self) -> bool {
        loop {
            let due = self.changes.borrow_mut().take(self.clock.now());
            let mut idle = due.is_empty();
            for (_, held) in due {
                let Some(collections) = self.authorized(&held).await else {
                    return false;
                };
                for (collection, seq) in collections {
                    if !self.sends(collection) {
                        continue;
                    }
                    if held.run_id.is_some() && takes_run(collection) {
                        self.write(DashboardInvalidatedParams {
                            run_id: held.run_id.clone(),
                            seq,
                            ..DashboardInvalidatedParams::new(collection, DashboardInvalidationReason::Changed)
                        });
                    } else {
                        self.hold_whole(collection);
                    }
                }
            }
            let whole = self.whole.borrow_mut().take(self.clock.now());
            let members = self.members.borrow_mut().take(self.clock.now());
            if !(whole.is_empty() && members.is_empty()) {
                idle = false;
                if self.standing().is_none() {
                    return false;
                }
            }
            for (_, collection) in whole {
                self.write(DashboardInvalidatedParams::new(
                    collection,
                    DashboardInvalidationReason::Changed,
                ));
            }
            for (daemon, ()) in members {
                self.write(DashboardInvalidatedParams {
                    daemon: Some(daemon),
                    ..DashboardInvalidatedParams::new(DashboardCollection::Fleet, DashboardInvalidationReason::Changed)
                });
            }
            if idle {
                return true;
            }
        }
    }

    /// The collections `held` makes stale for this caller, each with the event position to send, or
    /// `None` once the watch has ended. The caller is read before the check and again after it,
    /// since the check can wait on a read.
    async fn authorized(&self, held: &Held) -> Option<IndexMap<DashboardCollection, Option<i64>>> {
        let mut collections = IndexMap::new();
        for (&method, &seq) in &held.methods {
            let principal = self.standing()?;
            let allowed = self.allows(&principal, method, held.run_id.as_deref()).await;
            self.standing()?;
            if !allowed {
                continue;
            }
            for &collection in invalidation_sources(method) {
                later(&mut collections, collection, seq);
            }
        }
        Some(collections)
    }

    /// The per-notification check, for `principal`. A check that fails is a refusal.
    async fn allows(&self, principal: &Principal, method: NotificationMethod, run_id: Option<&str>) -> bool {
        let params = run_id.map_or_else(|| json!({}), |run_id| json!({ "runId": run_id }));
        let asked = self
            .authorizer
            .allows_notification(principal, method.as_str(), &params)
            .await;
        asked.unwrap_or(false)
    }

    /// One timer, for the earliest held entry.
    fn arm(self: &Rc<Self>) {
        if self.closed.get() {
            return;
        }
        self.timer.take();
        let dues = [
            self.changes.borrow().next_due(),
            self.whole.borrow().next_due(),
            self.members.borrow().next_due(),
        ];
        let Some(due) = dues.into_iter().flatten().reduce(f64::min) else {
            return;
        };
        let me = Rc::downgrade(self);
        let run = move || {
            if let Some(watcher) = me.upgrade() {
                watcher.pump();
            }
        };
        *self.timer.borrow_mut() = Some(set_timeout(run, due - self.clock.now()));
    }
}

/// Every watcher of one daemon, and the one listener on each source that feeds them.
pub struct DashboardInvalidations(Rc<Hub>);

struct Hub {
    opts: DashboardInvalidationsOptions,
    clock: Monotonic,
    /// In the order they were opened.
    watchers: RefCell<Vec<Rc<Watcher>>>,
    /// Changes no watcher has been put to the check for yet, by source: one entry a run, one for
    /// the agent registry (`None`). It is the daemon's, not a watcher's: what it holds and how full
    /// it is decide no frame and end no watch.
    intake: RefCell<Intake>,
    sorting: Cell<bool>,
    passed_over: Cell<u64>,
    attached: RefCell<Vec<Subscription>>,
    stopped: Cell<bool>,
}

#[derive(Default)]
struct Intake {
    held: HashMap<Option<String>, Methods>,
    /// The keys of `held`, oldest first.
    order: VecDeque<Option<String>>,
}

impl DashboardInvalidations {
    pub fn new(opts: DashboardInvalidationsOptions) -> Self {
        DashboardInvalidations(Rc::new(Hub {
            opts,
            clock: Monotonic::start(),
            watchers: RefCell::default(),
            intake: RefCell::default(),
            sorting: Cell::new(false),
            passed_over: Cell::new(0),
            attached: RefCell::default(),
            stopped: Cell::new(false),
        }))
    }

    /// Watchers open now.
    pub fn len(&self) -> usize {
        self.0.watchers.borrow().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Changes put to nobody because the intake was full, since this daemon started. For diagnostics.
    pub fn unheard(&self) -> u64 {
        self.0.passed_over.get()
    }

    /// What `dashboard.watch` answers: what this daemon announces, and how often at most.
    pub fn describe(&self) -> DashboardWatchResult {
        // A hub announces its members too, in the contract's order.
        let hub = self.0.opts.fleet.is_some();
        let announced = |collection: &DashboardCollection| {
            DASHBOARD_ANNOUNCED_COLLECTIONS.contains(collection) || (hub && *collection == DashboardCollection::Fleet)
        };
        DashboardWatchResult {
            collections: DashboardCollection::ALL.iter().copied().filter(announced).collect(),
            interval_ms: self.0.opts.limits.interval_ms,
        }
    }

    /// Start a watch for `subscriber`, or say which limit refused it. `opened` is the caller as its
    /// transport just read it: the grants the watch is held to until it ends.
    pub fn watch(
        &self,
        subscriber: Rc<dyn WatchSubscriber>,
        opened: Rc<Principal>,
    ) -> std::result::Result<DashboardWatch, WatchRefusal> {
        let (hub, limits) = (&self.0, &self.0.opts.limits);
        if hub.stopped.get() || self.len() >= limits.max_watchers {
            return Err(WatchRefusal::Daemon);
        }
        let credential = subscriber.credential_id();
        let watchers = hub.watchers.borrow();
        let mine = |watcher: &&Rc<Watcher>| watcher.subscriber.credential_id() == credential;
        if watchers.iter().filter(mine).count() >= limits.max_per_credential {
            return Err(WatchRefusal::Credential);
        }
        drop(watchers);
        let watcher = Watcher::open(hub, subscriber, opened);
        hub.watchers.borrow_mut().push(watcher.clone());
        if self.len() == 1 {
            hub.attach_sources();
        }
        Ok(DashboardWatch(watcher))
    }

    /// Timers set now.
    #[cfg(test)]
    pub(crate) fn timers(&self) -> usize {
        let watchers = self.0.watchers.borrow();
        watchers
            .iter()
            .filter(|watcher| watcher.timer.borrow().is_some())
            .count()
    }

    /// Close every watch and refuse new ones: the daemon is closing. No frame is sent.
    pub fn close(&self) {
        self.0.stopped.set(true);
        for watcher in self.0.all() {
            watcher.close();
        }
    }
}

impl Hub {
    fn all(&self) -> Vec<Rc<Watcher>> {
        self.watchers.borrow().clone()
    }

    fn forget(&self, closed: &Watcher) {
        self.watchers
            .borrow_mut()
            .retain(|watcher| !std::ptr::eq(Rc::as_ptr(watcher), closed));
        if self.watchers.borrow().is_empty() {
            self.attached.take();
            self.intake.take();
        }
    }

    fn attach_sources(self: &Rc<Self>) {
        let mut attached = Vec::new();
        let hub = Rc::downgrade(self);
        if let Some(fleet) = &self.opts.fleet {
            let hub = hub.clone();
            attached.push(fleet.on_change(Rc::new(move |id| {
                let Some(hub) = hub.upgrade() else { return };
                for watcher in hub.all() {
                    watcher.admit_member(id);
                }
            })));
        }
        let offer = move |method, run_id: Option<&str>, seq| {
            if let Some(hub) = hub.upgrade() {
                hub.offer(method, run_id, seq);
            }
        };
        if let Some(source) = &self.opts.source {
            let offer = offer.clone();
            attached.push(source.subscribe(Rc::new(move |event| {
                // Only where it happened is kept: the run and its position. Nothing it says.
                if let Some(method) = source_of(event) {
                    offer(method, Some(&event.run_id), Some(event.seq));
                }
            })));
        }
        if let Some(agents) = &self.opts.agents {
            let offer = offer.clone();
            attached.push(agents.on_change(Rc::new(move || offer(NotificationMethod::AgentChanged, None, None))));
        }
        if let Some(live_inputs) = &self.opts.live_inputs {
            attached.push(live_inputs.on_invalidated(Rc::new(move |run_id| {
                offer(NotificationMethod::InputInvalidated, Some(run_id), None);
            })));
        }
        *self.attached.borrow_mut() = attached;
    }

    /// Take one source notification into the intake. Nothing is decided for any watcher here: a run
    /// the intake has no room for is put to nobody, so a watch never shows that the intake filled.
    /// The agent registry is one fixed entry and always has room.
    fn offer(self: &Rc<Self>, method: NotificationMethod, run_id: Option<&str>, seq: Option<i64>) {
        {
            let mut intake = self.intake.borrow_mut();
            let key = run_id.map(str::to_owned);
            if let Some(held) = intake.held.get_mut(&key) {
                later(held, method, seq);
            } else {
                if run_id.is_some() && intake.held.len() >= self.opts.limits.max_intake_runs {
                    self.passed_over.set(self.passed_over.get() + 1);
                    return;
                }
                intake.order.push_back(key.clone());
                intake.held.insert(key, IndexMap::from([(method, seq)]));
            }
        }
        if !self.sorting.replace(true) {
            let hub = self.clone();
            orrery_base::spawn(async move {
                hub.sort().await;
                hub.sorting.set(false);
            });
        }
    }

    /// Put what the intake holds to each watcher, oldest first. One pass runs at a time and one
    /// watcher is asked at a time, so changes reach a watcher in the order they were taken and a
    /// check that waits on a read is not made by every watcher at once.
    async fn sort(&self) {
        // Out of the intake before anyone is asked: a later change of this run is a new entry.
        while let Some(held) = self.next() {
            for watcher in self.all() {
                watcher.admit(&held).await;
            }
        }
    }

    fn next(&self) -> Option<Held> {
        let mut intake = self.intake.borrow_mut();
        let run_id = intake.order.pop_front()?;
        let methods = intake.held.remove(&run_id)?;
        Some(Held { run_id, methods })
    }
}
