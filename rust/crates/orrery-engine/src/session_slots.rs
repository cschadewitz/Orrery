//! Agent session slots (#873), from packages/engine/src/session-slots.ts: optional ceilings on how
//! many agent sessions one daemon holds open at once, for the whole daemon, for one agent and for
//! one host.
//!
//! Every cap is optional and the default is unlimited. A cap applies only when the operator
//! wrote it in `orrery.config.yaml` (`limits.maxAgentSessions`, `agents[].maxSessions`,
//! `hosts[].maxSessions`); nothing is derived from the machine.
//!
//! The queue sits at session open, not at admission: runs are still accepted at once, and a
//! step that cannot have a slot waits *before* it spawns anything. A waiting step therefore
//! holds no process and no session, so a restart loses nothing - the resumed step asks again.
//!
//! Every session is counted whether or not any cap is set, so the read model can say how many
//! are open. The cap bounds live agent processes: the caller releases a slot only once the
//! process is confirmed gone, and a slot whose teardown could not be confirmed stays held and
//! is reported (`teardown_unconfirmed`) rather than handed to the next step. For the same reason
//! dropping a [`SessionSlot`] releases nothing.
//!
//! Ordering. Waiters that belong to a plan are ordered among themselves by plan priority
//! (`computeSchedule()` score, best first); waiters outside a plan by age. Between the two,
//! age decides: the older of the oldest plan waiter and the oldest other waiter goes next,
//! and if that is the plan side it is the plan's *best* waiter that goes. So a plan cannot
//! starve a run somebody started by hand, and inside a plan priority still holds.
//!
//! A waiter is granted when every cap it is subject to has room, and no earlier waiter is
//! blocked on one of those same caps - a later step never overtakes an earlier one for the
//! same slot. Waiters on unrelated caps do not block each other (a full host does not hold
//! up a step bound for another host).
//!
//! Waits that may never end. A `per-run` session holds its slot until its run ends.
//!
//! - **Proven impossible** fails at once with `CONFIG_INVALID`: a full cap whose every slot is
//!   held by a per-run session of the waiting step's *own* run that is not already closing.
//!   A run is one token; while its step waits the run cannot move, so it cannot end and
//!   cannot release them. (Cancelling it still works: that removes the waiter.) Two per-run
//!   agents in one run under a cap of one is the common case.
//! - **Possibly stuck** is everything a wait-for check over the whole queue cannot clear: the
//!   slots in the way are pinned by runs above the step, or by runs whose own children wait.
//!   Those runs *usually* cannot end, but not provably - a `parallel` with `join: any` can
//!   finish through another branch and cancel the waiting one. So these are never failed as
//!   impossible: the wait reason says the step may never be granted, and the operator's
//!   optional `limits.agentSlotWaitMs` deadline, when set, ends the wait with `STEP_TIMEOUT`.
//!   A slot already closing is never counted as stuck: it comes back on its own.
//!
//! A queue that is merely long is never cut off, unless the operator set that deadline.
//!
//! Remote daemons (#884). A session of a delegating agent (`type: orrery-daemon`) is also subject
//! to its remote's cap: the remote daemon's own `limits.maxAgentSessions`, as its `hello`
//! reports it. This daemon counts the sessions it holds open to each remote and waits, like
//! for any other cap, once that count reaches the remote's. The remote still enforces its cap
//! itself, which is what bounds several parents sharing it.
//!
//! Pools (#1237, experimental `tailnet-hosts`). A pool agent's session may go to any member of its
//! pool ([`SessionSlotRequest::pool`]): it is granted when the daemon, agent and host caps have room
//! and at least one member has room that no earlier waiter is queued for, and it takes the
//! least used of those members (the first listed on a tie). The granted slot names the member
//! ([`SessionSlot::remote_id`]), and the session goes there. When every member is full, the
//! waiter is blocked on every member's cap, so a later step for one of them does not overtake
//! it. A pool wait is proven impossible (or possibly stuck) only when *every* member is full
//! and every slot of each is pinned as above; one member that can come free is enough to wait.
//! A retried step bound to the member it went to is an ordinary `remote_id` request.
//!
//! Draining (#1237). A pool member the operator marked draining (`pools[].draining`) is not
//! considered for a pool request: it is neither granted nor waited on, and it is read again on
//! every pass, so a step already queued when its member starts draining goes elsewhere. A
//! `remote_id` request for it (a step bound to it) is untouched, so work already there finishes.
//! A pool request whose every member is draining is refused at once with `DELEGATION_REFUSED`
//! rather than left to wait for a member that will never take it. `view().in_use.remotes`
//! counts the slots held on each remote, so a draining member can be seen to be idle.
//!
//! Reserved slots (#1881). A daemon-owned session that must open whatever the steps hold - the
//! coordinator's, so a daemon whose slots are all busy can still be asked what is running - takes
//! a slot of its own class (`reserve`), bounded only by that class's own count. It is outside
//! `limits.maxAgentSessions` and every agent, host and remote cap, never queues and never counts
//! toward a step's wait. Its teardown is held to the same rule: an unconfirmed exit keeps it held
//! and is reported in `teardown_unconfirmed`.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::rc::Rc;
use std::time::Duration;

use indexmap::{IndexMap, IndexSet};
use orrery_base::{
    AbortListener, AbortSignal, ErrorCode, LocalBoxFuture, OrreryError, Promise, Resolver, Result, json,
};
use serde::Serialize;
use tokio::task::AbortHandle;

/// The caps one session open is subject to. An absent cap is unlimited.
#[derive(Clone, Default)]
pub struct SessionSlotCaps {
    pub daemon: Option<i64>,
    pub agent: Option<i64>,
    pub host: Option<i64>,
    /// The cap of the remote daemon the session delegates to ([`SessionSlotRequest::remote_id`]).
    pub remote: Option<i64>,
    /// For a pool request: each member's cap, by its `remotes[]` id (`None` is unlimited).
    pub pool_member: Option<Rc<dyn Fn(&str) -> Option<i64>>>,
}

/// What the daemon is configured with, for the read model. Only what is set appears.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfiguredSessionLimits {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_agent_sessions: Option<i64>,
    /// How long a step may wait for a slot before it fails; absent is no deadline.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_slot_wait_ms: Option<i64>,
    pub agents: IndexMap<String, i64>,
    pub hosts: IndexMap<String, i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct SessionSlotsInUse {
    pub total: i64,
    pub agents: IndexMap<String, i64>,
    pub hosts: IndexMap<String, i64>,
    /// Remote id -> slots held for sessions delegated to it; remotes with none are left out.
    pub remotes: IndexMap<String, i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSlotsView {
    pub limits: ConfiguredSessionLimits,
    pub in_use: SessionSlotsInUse,
    /// Steps waiting for a slot right now.
    pub queued: usize,
    /// Slots still held because their process's exit could not be confirmed. Each one is a
    /// process that may still be running; it is reported, never silently handed on.
    pub teardown_unconfirmed: usize,
}

/// The pool a pool agent's session goes to (#1237).
#[derive(Clone)]
pub struct SlotPool {
    pub id: String,
    /// Its members' `remotes[]` ids, in order.
    pub remotes: Vec<String>,
    /// The members draining now, asked again on every pass like `caps`.
    pub draining: Option<Rc<dyn Fn() -> Vec<String>>>,
}

pub type OnWait = Rc<dyn Fn(String) -> LocalBoxFuture<'static, Result<()>>>;

#[derive(Clone)]
pub struct SessionSlotRequest {
    pub agent_id: String,
    pub host_id: String,
    /// The remote daemon (its `remotes[]` id) a delegating agent's session goes to (#884).
    pub remote_id: Option<String>,
    /// Instead of `remote_id`: a pool. The slot is granted on one member, which it names.
    pub pool: Option<SlotPool>,
    /// The caps this open is subject to, asked again on every pass over the queue so a cap the
    /// operator raised or lowered while the step waits takes effect for it too.
    pub caps: Rc<dyn Fn() -> SessionSlotCaps>,
    /// The run this step belongs to, then its parent, grandparent and so on.
    pub runs: Vec<String>,
    /// This open becomes a `per-run` session of that run, holding its slot until the run ends.
    pub pinned_to: Option<String>,
    /// Plan priority score (higher goes first); absent for a step outside any plan.
    pub priority: Option<f64>,
    /// Give up after this long with `STEP_TIMEOUT`; absent waits as long as it takes.
    pub deadline_ms: Option<i64>,
    pub signal: Option<AbortSignal>,
    /// Told why the step is waiting, once when it starts waiting and again whenever the reason
    /// changes. Calls are serialized, and `acquire` resolves only after the last one settled,
    /// so whatever the caller emits here lands before whatever it emits once it has the slot.
    pub on_wait: Option<OnWait>,
}

impl SessionSlotRequest {
    /// A request with only what every request has.
    pub fn new(
        agent_id: impl Into<String>,
        host_id: impl Into<String>,
        caps: impl Fn() -> SessionSlotCaps + 'static,
    ) -> Self {
        SessionSlotRequest {
            agent_id: agent_id.into(),
            host_id: host_id.into(),
            remote_id: None,
            pool: None,
            caps: Rc::new(caps),
            runs: Vec::new(),
            pinned_to: None,
            priority: None,
            deadline_ms: None,
            signal: None,
            on_wait: None,
        }
    }
}

/// The class a reserved slot belongs to; each class is counted alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReservedSlotClass {
    Coordinator,
}

impl ReservedSlotClass {
    pub fn as_str(self) -> &'static str {
        match self {
            ReservedSlotClass::Coordinator => "coordinator",
        }
    }
}

/// A request for a reserved slot (see the module comment).
#[derive(Clone, Debug)]
pub struct ReservedSlotRequest {
    pub class: ReservedSlotClass,
    pub agent_id: String,
    pub host_id: String,
    /// How many slots of the class may be held at once.
    pub max: i64,
}

/// A held slot. Clones are the same slot.
#[derive(Clone)]
pub struct SessionSlot(Rc<SlotHandle>);

struct SlotHandle {
    slots: Rc<Inner>,
    record: u64,
    remote_id: Option<String>,
}

impl SessionSlot {
    /// The remote the slot is counted under: `remote_id`, or the member a pool request was granted.
    pub fn remote_id(&self) -> Option<&str> {
        self.0.remote_id.as_deref()
    }

    /// Return the slot. Safe to call any number of times; only the first counts.
    pub fn release(&self) {
        let Some(record) = self.0.slots.held.borrow_mut().remove(&self.0.record) else {
            return;
        };
        self.0.slots.returned(&record);
    }

    /// The session is being torn down: it will come back on its own, so nobody counts on it staying.
    pub fn closing(&self) {
        let reserved = {
            let mut held = self.0.slots.held.borrow_mut();
            match held.get_mut(&self.0.record) {
                Some(record) if !record.closing => record.closing = true,
                _ => return,
            }
            held.get(&self.0.record).is_some_and(|record| record.reserved.is_some())
        };
        if !reserved {
            self.0.slots.pump();
        }
    }

    /// Its teardown could not confirm the process exited: keep it held, and report it.
    pub fn unconfirmed(&self) {
        if let Some(record) = self.0.slots.held.borrow_mut().get_mut(&self.0.record) {
            record.unconfirmed = true;
        }
    }
}

impl fmt::Debug for SessionSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionSlot")
            .field("remote_id", &self.0.remote_id)
            .finish_non_exhaustive()
    }
}

struct Held {
    agent_id: String,
    host_id: String,
    remote_id: Option<String>,
    pinned_to: Option<String>,
    closing: bool,
    unconfirmed: bool,
    /// A reserved slot: counted by its class alone, never against a cap.
    reserved: Option<ReservedSlotClass>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    Daemon,
    Agent(String),
    Host(String),
    Remote(String),
    Pool(String),
}

impl Key {
    /// `sameKey`: whether this held slot counts under the key.
    fn counts(&self, held: &Held) -> bool {
        match self {
            Key::Daemon => true,
            Key::Agent(id) => *id == held.agent_id,
            Key::Host(id) => *id == held.host_id,
            Key::Remote(id) => held.remote_id.as_ref() == Some(id),
            Key::Pool(_) => false,
        }
    }
}

type Blocked = HashMap<Key, String>;

struct Blocker {
    key: Key,
    reason: String,
}

/// A cap a request is subject to, with its use and where it applies.
struct Cap {
    key: Key,
    cap: i64,
    used: i64,
    location: String,
}

struct Member {
    id: String,
    cap: Option<i64>,
    used: i64,
}

/// A full cap whose every slot is pinned.
struct Pinned {
    used: i64,
    cap: i64,
    location: String,
    agents: IndexSet<String>,
}

struct Waiter {
    seq: u64,
    request: SessionSlotRequest,
    slot: Resolver<Result<SessionSlot>>,
    reason: RefCell<Option<String>>,
    told: RefCell<Promise<()>>,
    listener: RefCell<Option<AbortListener>>,
    timer: RefCell<Option<AbortHandle>>,
}

impl Waiter {
    fn resolve(&self, slot: SessionSlot) {
        self.dispose();
        let told = self.told.borrow().clone();
        if told.is_settled() {
            self.slot.resolve(Ok(slot));
            return;
        }
        // Hand the slot over only after every reason the caller was told has landed.
        let resolver = self.slot.clone();
        orrery_base::spawn(async move {
            told.await;
            resolver.resolve(Ok(slot));
        });
    }

    fn reject(&self, error: OrreryError) {
        self.dispose();
        self.slot.resolve(Err(error));
    }

    fn dispose(&self) {
        if let Some(timer) = self.timer.take() {
            timer.abort();
        }
        drop(self.listener.take());
    }

    fn tell(&self, reason: String) {
        let Some(on_wait) = self.request.on_wait.clone() else {
            return;
        };
        let before = self.told.borrow().clone();
        *self.told.borrow_mut() = Promise::spawn(async move {
            before.await;
            // What the caller did with the reason does not decide whether it gets the slot.
            let _ = on_wait(reason).await;
        });
    }
}

struct Inner {
    configured: Box<dyn Fn() -> ConfiguredSessionLimits>,
    total: Cell<i64>,
    by_agent: RefCell<IndexMap<String, i64>>,
    by_host: RefCell<IndexMap<String, i64>>,
    by_remote: RefCell<IndexMap<String, i64>>,
    /// By number, which is the order they were taken in.
    held: RefCell<BTreeMap<u64, Held>>,
    next_held: Cell<u64>,
    waiters: RefCell<Vec<Rc<Waiter>>>,
    seq: Cell<u64>,
    reserved_held: RefCell<IndexMap<&'static str, i64>>,
}

/// Clones are the same set of slots.
#[derive(Clone)]
pub struct SessionSlots(Rc<Inner>);

impl Default for SessionSlots {
    fn default() -> Self {
        SessionSlots::new(ConfiguredSessionLimits::default)
    }
}

impl SessionSlots {
    pub fn new(configured: impl Fn() -> ConfiguredSessionLimits + 'static) -> Self {
        SessionSlots(Rc::new(Inner {
            configured: Box::new(configured),
            total: Cell::new(0),
            by_agent: RefCell::default(),
            by_host: RefCell::default(),
            by_remote: RefCell::default(),
            held: RefCell::default(),
            next_held: Cell::new(0),
            waiters: RefCell::default(),
            seq: Cell::new(0),
            reserved_held: RefCell::default(),
        }))
    }

    /// A slot of a reserved class at once, or `None` when the class already holds `max`. Outside
    /// every cap and the queue; see the module comment.
    pub fn reserve(&self, request: ReservedSlotRequest) -> Option<SessionSlot> {
        let class = request.class.as_str();
        let used = count(&self.0.reserved_held, class);
        if used >= request.max {
            return None;
        }
        self.0.reserved_held.borrow_mut().insert(class, used + 1);
        Some(self.0.hold(Held {
            agent_id: request.agent_id,
            host_id: request.host_id,
            remote_id: None,
            pinned_to: None,
            closing: false,
            unconfirmed: false,
            reserved: Some(request.class),
        }))
    }

    /// The reserved slots held now, by class; classes with none are left out.
    pub fn reserved_in_use(&self) -> IndexMap<&'static str, i64> {
        in_use(&self.0.reserved_held)
    }

    /// A slot at once when one is free and nobody is queued for it; otherwise `None`.
    pub fn try_acquire(&self, request: &SessionSlotRequest) -> Option<SessionSlot> {
        let queued = self.0.queued_blocks();
        if !self.0.blockers(request, &queued).is_empty() {
            return None;
        }
        Some(self.0.take(request, &queued))
    }

    /// A slot, waiting for one when needed. The request is in the queue when this returns. Fails
    /// with `CANCELLED` when `signal` aborts first.
    pub fn acquire(&self, request: SessionSlotRequest) -> Promise<Result<SessionSlot>> {
        if let Some(slot) = self.try_acquire(&request) {
            return Promise::resolved(Ok(slot));
        }
        if let Some(refused) = pool_refusal(&request) {
            return Promise::resolved(Err(refused));
        }
        if request.signal.as_ref().is_some_and(AbortSignal::aborted) {
            return Promise::resolved(Err(cancelled()));
        }
        let (promise, slot) = Promise::with_resolver();
        let waiter = Rc::new(Waiter {
            seq: self.0.seq.replace(self.0.seq.get() + 1),
            request,
            slot,
            reason: RefCell::new(None),
            told: RefCell::new(Promise::resolved(())),
            listener: RefCell::new(None),
            timer: RefCell::new(None),
        });
        let leave = {
            let (slots, waiter) = (Rc::downgrade(&self.0), Rc::downgrade(&waiter));
            move |error: fn(&Waiter) -> OrreryError| {
                if let (Some(slots), Some(waiter)) = (slots.upgrade(), waiter.upgrade()) {
                    slots.leave(&waiter, error(&waiter));
                }
            }
        };
        if let Some(signal) = &waiter.request.signal {
            let leave = leave.clone();
            *waiter.listener.borrow_mut() = Some(signal.on_abort(move |_| leave(|_| cancelled())));
        }
        if let Some(ms) = waiter.request.deadline_ms {
            let timer = orrery_base::spawn(async move {
                tokio::time::sleep(timer_delay(ms)).await;
                leave(|waiter| {
                    let ms = waiter.request.deadline_ms.unwrap_or_default();
                    let reason = waiter.reason.borrow();
                    let reason = reason.as_deref().unwrap_or("waiting for an agent slot");
                    OrreryError::new(
                        ErrorCode::StepTimeout,
                        format!("no agent slot within {ms}ms (limits.agentSlotWaitMs): {reason}"),
                    )
                });
            });
            *waiter.timer.borrow_mut() = Some(timer.abort_handle());
        }
        self.0.waiters.borrow_mut().push(waiter);
        self.0.pump();
        promise
    }

    /// Grant whoever can go now. Call after anything that may have freed room (a cap raised).
    pub fn pump(&self) {
        self.0.pump();
    }

    pub fn view(&self) -> SessionSlotsView {
        SessionSlotsView {
            limits: (self.0.configured)(),
            in_use: SessionSlotsInUse {
                total: self.0.total.get(),
                agents: in_use(&self.0.by_agent),
                hosts: in_use(&self.0.by_host),
                remotes: in_use(&self.0.by_remote),
            },
            queued: self.0.waiters.borrow().len(),
            teardown_unconfirmed: self.0.held.borrow().values().filter(|held| held.unconfirmed).count(),
        }
    }
}

impl Inner {
    fn leave(self: &Rc<Self>, waiter: &Rc<Waiter>, error: OrreryError) {
        if !self.unqueue(waiter) {
            return;
        }
        waiter.reject(error);
        // Leaving the queue can unblock whoever was queued behind this waiter.
        self.pump();
    }

    fn unqueue(&self, waiter: &Waiter) -> bool {
        let mut waiters = self.waiters.borrow_mut();
        let before = waiters.len();
        waiters.retain(|queued| queued.seq != waiter.seq);
        waiters.len() < before
    }

    fn waiting(&self) -> Vec<Rc<Waiter>> {
        self.waiters.borrow().clone()
    }

    fn pump(self: &Rc<Self>) {
        for waiter in self.waiting() {
            if let Some(refused) = pool_refusal(&waiter.request) {
                self.unqueue(&waiter);
                waiter.reject(refused);
            }
        }
        for waiter in self.waiting() {
            if let Some(impossible) = self.proven_impossible(&waiter.request) {
                self.unqueue(&waiter);
                waiter.reject(OrreryError::new(ErrorCode::ConfigInvalid, impossible));
            }
        }
        let mut blocked = Blocked::new();
        let uncertain = self.possibly_stuck();
        for waiter in self.ordered() {
            let reasons = self.blockers(&waiter.request, &blocked);
            let Some(first) = reasons.first() else {
                self.unqueue(&waiter);
                waiter.resolve(self.take(&waiter.request, &blocked));
                continue;
            };
            let reason = match uncertain.get(&waiter.seq) {
                Some(stuck) => format!("{}; {stuck}", first.reason),
                None => first.reason.clone(),
            };
            block(&mut blocked, reasons);
            if waiter.reason.borrow().as_ref() != Some(&reason) {
                *waiter.reason.borrow_mut() = Some(reason.clone());
                waiter.tell(reason);
            }
        }
    }

    /// Every full cap this request is subject to, plus any cap an earlier waiter is blocked on.
    fn blockers(&self, request: &SessionSlotRequest, queued: &Blocked) -> Vec<Blocker> {
        let mut out = Vec::new();
        for Cap {
            key,
            cap,
            used,
            location,
        } in self.caps_of(request)
        {
            if used >= cap {
                let reason = format!("waiting for an agent slot: {used} of {cap} in use {location}");
                out.push(Blocker { key, reason });
            } else if let Some(ahead) = queued.get(&key) {
                let reason = ahead.clone();
                out.push(Blocker { key, reason });
            }
        }
        if let Some(pool) = &request.pool
            && self.pool_member(request, queued).is_none()
        {
            let members = self.pool_members(request);
            // Every member draining: nothing to wait on, and `pool_refusal` refuses it.
            if members.is_empty() {
                out.push(Blocker {
                    key: Key::Pool(pool.id.clone()),
                    reason: format!("every member of pool {} is draining", pool.id),
                });
            }
            let uses: Vec<String> = members
                .iter()
                .map(|Member { id, cap, used }| {
                    let cap = cap.map_or_else(|| "unlimited".to_owned(), |cap| cap.to_string());
                    let queued = if queued.contains_key(&Key::Remote(id.clone())) {
                        ", queued"
                    } else {
                        ""
                    };
                    format!("{id}: {used} of {cap}{queued}")
                })
                .collect();
            let reason = format!(
                "waiting for an agent slot in pool {}: every member is in use or has an earlier step waiting ({})",
                pool.id,
                uses.join("; ")
            );
            out.extend(members.into_iter().map(|member| Blocker {
                key: Key::Remote(member.id),
                reason: reason.clone(),
            }));
        }
        out
    }

    /// A pool request's members that are not draining, with each one's cap and use.
    fn pool_members(&self, request: &SessionSlotRequest) -> Vec<Member> {
        let caps = (request.caps)();
        let Some(pool) = &request.pool else { return Vec::new() };
        let draining = pool.draining.as_ref().map(|draining| draining()).unwrap_or_default();
        pool.remotes
            .iter()
            .filter(|id| !draining.contains(id))
            .map(|id| Member {
                id: id.clone(),
                cap: caps.pool_member.as_ref().and_then(|cap| cap(id)),
                used: count(&self.by_remote, id),
            })
            .collect()
    }

    /// The member a pool request would be granted on now: one with room that no earlier waiter is
    /// queued for, the least used of them, the first listed on a tie. `None` when none has.
    fn pool_member(&self, request: &SessionSlotRequest, queued: &Blocked) -> Option<String> {
        let mut best: Option<Member> = None;
        for member in self.pool_members(request) {
            let full = member.cap.is_some_and(|cap| member.used >= cap);
            if full || queued.contains_key(&Key::Remote(member.id.clone())) {
                continue;
            }
            if best.as_ref().is_none_or(|best| member.used < best.used) {
                best = Some(member);
            }
        }
        best.map(|best| best.id)
    }

    /// The caps this request is subject to, with their use and where they apply.
    fn caps_of(&self, request: &SessionSlotRequest) -> Vec<Cap> {
        let caps = (request.caps)();
        let mut out = Vec::new();
        let mut add = |key, cap: Option<i64>, used, location: String| {
            if let Some(cap) = cap {
                out.push(Cap {
                    key,
                    cap,
                    used,
                    location,
                });
            }
        };
        add(Key::Daemon, caps.daemon, self.total.get(), "on this daemon".to_owned());
        let agent = &request.agent_id;
        add(
            Key::Agent(agent.clone()),
            caps.agent,
            count(&self.by_agent, agent),
            format!("for agent {agent}"),
        );
        let host = &request.host_id;
        add(
            Key::Host(host.clone()),
            caps.host,
            count(&self.by_host, host),
            format!("on host {host}"),
        );
        if let Some(remote) = &request.remote_id {
            add(
                Key::Remote(remote.clone()),
                caps.remote,
                count(&self.by_remote, remote),
                format!("on remote {remote} (its limits.maxAgentSessions)"),
            );
        }
        out
    }

    /// The agents of the slots under `key` that one of `runs` pins and that are not closing, one
    /// for each slot.
    fn pinned(&self, key: &Key, runs: &HashSet<String>) -> Vec<String> {
        let held = self.held.borrow();
        held.values()
            .filter(|held| {
                !held.closing && held.pinned_to.as_ref().is_some_and(|run| runs.contains(run)) && key.counts(held)
            })
            .map(|held| held.agent_id.clone())
            .collect()
    }

    /// A full cap of this request's whose every slot is pinned by one of `runs` and not closing.
    fn pinned_full(&self, request: &SessionSlotRequest, runs: &HashSet<String>) -> Option<Pinned> {
        for full in self.caps_of(request).into_iter().filter(|cap| cap.used >= cap.cap) {
            let pinned = self.pinned(&full.key, runs);
            if at_least(&pinned, full.cap) {
                return Some(Pinned {
                    used: full.used,
                    cap: full.cap,
                    location: full.location,
                    agents: pinned.into_iter().collect(),
                });
            }
        }
        self.pool_pinned_full(request, runs)
    }

    /// For a pool request: every member full, each with every slot pinned by one of `runs` and
    /// not closing. One member with room, an unlimited one or one with an unpinned slot is
    /// capacity that can still come free, so the pool is not blocked.
    fn pool_pinned_full(&self, request: &SessionSlotRequest, runs: &HashSet<String>) -> Option<Pinned> {
        let pool = request.pool.as_ref()?;
        let members = self.pool_members(request);
        if members.is_empty() {
            return None;
        }
        let mut out = Pinned {
            used: 0,
            cap: 0,
            location: format!("on every member of pool {} (their limits.maxAgentSessions)", pool.id),
            agents: IndexSet::new(),
        };
        for member in members {
            let cap = member.cap.filter(|cap| member.used >= *cap)?;
            let pinned = self.pinned(&Key::Remote(member.id), runs);
            if !at_least(&pinned, cap) {
                return None;
            }
            out.used += member.used;
            out.cap += cap;
            out.agents.extend(pinned);
        }
        Some(out)
    }

    /// Why this request can never be granted, when that is proven (see the module comment).
    fn proven_impossible(&self, request: &SessionSlotRequest) -> Option<String> {
        let own = request.runs.first()?;
        let full = self.pinned_full(request, &HashSet::from([own.clone()]))?;
        Some(format!(
            "an agent slot can never be free for agent {}: {} of {} in use {}, \
             all held by per-run sessions of this same run ({}), which keep their slots until the run ends \
             and the run cannot move on while this step waits; raise the cap, or give those agents sessionMode: per-step",
            request.agent_id,
            full.used,
            full.cap,
            full.location,
            list(&full.agents),
        ))
    }

    /// Waiters a wait-for check cannot clear: drop any whose full caps include a slot that is not
    /// pinned by a run that is itself waiting (as some waiter's own run or ancestor), and repeat.
    /// What is left may never be granted - but only may, so it is reported, not failed. By `seq`.
    fn possibly_stuck(&self) -> HashMap<u64, String> {
        let mut stuck = self.waiting();
        loop {
            let runs: HashSet<String> = stuck
                .iter()
                .flat_map(|waiter| waiter.request.runs.iter().cloned())
                .collect();
            let full: Vec<_> = stuck
                .iter()
                .map(|waiter| self.pinned_full(&waiter.request, &runs))
                .collect();
            if full.iter().all(Option::is_some) {
                let bound = if (self.configured)().agent_slot_wait_ms.is_none() {
                    "; set limits.agentSlotWaitMs to bound the wait, raise the cap, or make those agents per-step"
                } else {
                    ""
                };
                return stuck
                    .iter()
                    .zip(full.into_iter().flatten())
                    .map(|(waiter, full)| {
                        let agents = list(&full.agents);
                        let why = format!(
                            "it may never be granted: the slots are held by per-run sessions ({agents}) of runs that \
                             are themselves waiting on this queue{bound}"
                        );
                        (waiter.seq, why)
                    })
                    .collect();
            }
            let mut kept = full.iter().map(Option::is_some);
            stuck.retain(|_| kept.next().unwrap_or(false));
        }
    }

    /// What the waiters already queued are blocked on, so a newcomer does not overtake them.
    fn queued_blocks(&self) -> Blocked {
        let mut blocked = Blocked::new();
        for waiter in self.ordered() {
            let reasons = self.blockers(&waiter.request, &blocked);
            block(&mut blocked, reasons);
        }
        blocked
    }

    /// Plan waiters by priority, other waiters by age, the two sides merged by age.
    fn ordered(&self) -> Vec<Rc<Waiter>> {
        // The queue itself is in order of age.
        let (mut planned, other): (Vec<_>, Vec<_>) = self
            .waiting()
            .into_iter()
            .partition(|waiter| waiter.request.priority.is_some());
        // `+ 0.0` makes -0 and 0 a tie.
        let score = |waiter: &Waiter| waiter.request.priority.unwrap_or_default() + 0.0;
        planned.sort_by(|a, b| score(b).total_cmp(&score(a)));
        let mut out = Vec::with_capacity(planned.len() + other.len());
        let mut other = other.into_iter().peekable();
        while let Some(oldest_planned) = planned.iter().map(|waiter| waiter.seq).min() {
            match other.next_if(|other| other.seq < oldest_planned) {
                Some(older) => out.push(older),
                None => out.push(planned.remove(0)),
            }
        }
        out.extend(other);
        out
    }

    fn take(self: &Rc<Self>, request: &SessionSlotRequest, queued: &Blocked) -> SessionSlot {
        let remote_id = if request.pool.is_some() {
            self.pool_member(request, queued)
        } else {
            request.remote_id.clone()
        };
        self.total.set(self.total.get() + 1);
        add(&self.by_agent, &request.agent_id, 1);
        add(&self.by_host, &request.host_id, 1);
        if let Some(remote_id) = &remote_id {
            add(&self.by_remote, remote_id, 1);
        }
        self.hold(Held {
            agent_id: request.agent_id.clone(),
            host_id: request.host_id.clone(),
            remote_id,
            pinned_to: request.pinned_to.clone().filter(|run| !run.is_empty()),
            closing: false,
            unconfirmed: false,
            reserved: None,
        })
    }

    fn hold(self: &Rc<Self>, held: Held) -> SessionSlot {
        let record = self.next_held.replace(self.next_held.get() + 1);
        let remote_id = held.remote_id.clone();
        self.held.borrow_mut().insert(record, held);
        SessionSlot(Rc::new(SlotHandle {
            slots: self.clone(),
            record,
            remote_id,
        }))
    }

    /// Count a slot that is no longer held as free.
    fn returned(self: &Rc<Self>, held: &Held) {
        if let Some(class) = held.reserved {
            let used = count(&self.reserved_held, class.as_str());
            self.reserved_held.borrow_mut().insert(class.as_str(), used - 1);
            return;
        }
        self.total.set(self.total.get() - 1);
        add(&self.by_agent, &held.agent_id, -1);
        add(&self.by_host, &held.host_id, -1);
        if let Some(remote_id) = &held.remote_id {
            add(&self.by_remote, remote_id, -1);
        }
        self.pump();
    }
}

type Counts<K> = RefCell<IndexMap<K, i64>>;

fn count<K: std::borrow::Borrow<str> + std::hash::Hash + Eq>(counts: &Counts<K>, id: &str) -> i64 {
    counts.borrow().get(id).copied().unwrap_or(0)
}

fn add(counts: &Counts<String>, id: &str, by: i64) {
    let mut counts = counts.borrow_mut();
    match counts.get_mut(id) {
        Some(used) => *used += by,
        None => _ = counts.insert(id.to_owned(), by),
    }
}

fn in_use<K: Clone + std::hash::Hash + Eq>(counts: &Counts<K>) -> IndexMap<K, i64> {
    let counts = counts.borrow();
    counts
        .iter()
        .filter(|(_, used)| **used > 0)
        .map(|(id, used)| (id.clone(), *used))
        .collect()
}

/// `pinned.length >= cap`.
fn at_least(pinned: &[String], cap: i64) -> bool {
    i64::try_from(pinned.len()).is_ok_and(|pinned| pinned >= cap)
}

/// Add what is not blocked yet; the first reason stands.
fn block(blocked: &mut Blocked, reasons: Vec<Blocker>) {
    for Blocker { key, reason } in reasons {
        blocked.entry(key).or_insert(reason);
    }
}

fn list(ids: &IndexSet<String>) -> String {
    ids.iter().map(String::as_str).collect::<Vec<_>>().join(", ")
}

fn cancelled() -> OrreryError {
    OrreryError::new(ErrorCode::Cancelled, "cancelled")
}

/// The delay `setTimeout` uses: outside 1 to 2^31 - 1 ms it is 1 ms.
fn timer_delay(ms: i64) -> Duration {
    let ms = if (1..=i64::from(i32::MAX)).contains(&ms) { ms } else { 1 };
    Duration::from_millis(ms.unsigned_abs())
}

/// The refusal of a pool request whose every member is draining (#1237): no member will take a
/// new step, so it is refused rather than queued. `None` for any other request.
fn pool_refusal(request: &SessionSlotRequest) -> Option<OrreryError> {
    let pool = request.pool.as_ref()?;
    let draining = pool.draining.as_ref().map(|draining| draining()).unwrap_or_default();
    if !pool.remotes.iter().all(|id| draining.contains(id)) {
        return None;
    }
    let error = OrreryError::new(
        ErrorCode::DelegationRefused,
        format!(
            "every member of pool {} is draining ({}), so it takes no new steps. Nothing was sent. \
             Add a member, or take one out of pools[].draining.",
            pool.id,
            pool.remotes.join(", ")
        ),
    );
    Some(error.with_details(json!({ "reason": "pool-draining", "profile": pool.id })))
}

#[cfg(test)]
mod tests;
