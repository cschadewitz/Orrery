//! The lifecycle bus (#1932, experimental flag `hooks`; docs/hooks.md): one typed, replayable stream
//! of lifecycle events, read by hooks and by anything else that wants Orrery's lifecycle (the
//! coordinator's watches, peer collaboration, feedback triggers), so nobody builds a second one.
//!
//! Where events come from:
//! - **Run logs**, through `EventStore::subscribe`, which tells the bus of a record only after it is
//!   durable. Each run is folded from its first record (`run_events.rs`); a run the bus first hears
//!   of part-way through is folded from its log up to that record without delivering the earlier
//!   ones, which happened before the bus was listening. The fold is kept for at most
//!   `run_folds` runs and rebuilt from the log when an evicted run appends again.
//! - **Plan journals**, through `PlanJournal::subscribe`, also after the append (`plan_records.rs`).
//! - **Memory journals**, read by cursor whenever project memory says it changed (`attach_memory`;
//!   `memory_records.rs`).
//! - **The daemon's own records** (`publish_daemon`; `daemon_records.rs`), which are not durable.
//!
//! What a consumer gets: every delivery of every log once, in that log's order, with a cursor
//! (`cursor.rs`); a bounded queue per consumer (`subscription.rs`); and `replay` from a cursor, so
//! a consumer that keeps its last cursor durably resumes after a restart. Events of different logs
//! are not ordered against each other.
//!
//! Only observe events travel on the bus. Gates are decision points in code (`gates.rs`): a gate's
//! answer is needed before the record exists. The names reserved for peer collaboration, the
//! coordinator and feedback triggers (`RESERVED_LIFECYCLE_EVENT_NAMES`) are published here, observe
//! only, once their owners add them to the catalogue with a mapper and a source kind
//! (`LifecycleSourceKind`).
//!
//! A record the bus cannot map, or an event that fails its schema, is reported (`problem`) and not
//! delivered; it never stops the stream. Nothing here waits for time to pass.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use indexmap::IndexMap;
use orrery_base::{OrreryError, Promise, Resolver, Result, Subscription};
use orrery_model::{MemoryEvent, OrreryEvent, PlanEvent};
use orrery_store::{EventFilter, EventRange, EventStore, MemoryJournal, PlanJournal};

use super::cursor::{LifecycleCursor, LifecycleDelivery, LifecycleLog, LifecycleSourceKind};
use super::daemon_records::{DaemonLifecycleRecord, map_daemon_record};
use super::deliveries::{LifecycleRefusal, record_deliveries};
use super::event::LifecycleEvent;
use super::limits::LifecycleLimits;
use super::memory_records::{MemoryLifecycleFold, map_memory_event};
use super::plan_records::map_plan_event;
use super::replay::{LifecycleReplaySources, replay_lifecycle};
use super::run_events::{RunLifecycleFold, map_run_event};
use super::subscription::{LifecycleConsumer, LifecycleSubscription, LifecycleSubscriptionOptions};
use crate::schemas::typed;

/// Something the bus could not do: a record it could not map or read, an event its schema refused.
#[derive(Debug, Clone, Default)]
pub struct LifecycleProblem {
    pub message: String,
    pub log: Option<LifecycleLog>,
    pub cursor: Option<LifecycleCursor>,
    pub cause: Option<OrreryError>,
}

#[derive(Clone)]
pub struct LifecycleBusOptions {
    pub events: Rc<dyn EventStore>,
    pub plans: Option<Rc<dyn PlanJournal>>,
    pub limits: LifecycleLimits,
    /// Told of every problem; the daemon logs them.
    pub problem: Option<Rc<dyn Fn(LifecycleProblem)>>,
}

impl LifecycleBusOptions {
    pub fn new(events: Rc<dyn EventStore>) -> Self {
        LifecycleBusOptions {
            events,
            plans: None,
            limits: LifecycleLimits::default(),
            problem: None,
        }
    }
}

/// Project memory, as the bus reads it: its journals, and a signal that one of them changed.
pub trait LifecycleMemorySource {
    fn journal(&self) -> Rc<dyn MemoryJournal>;
    /// Calls `listener` after each change until the subscription ends. `MemoryService::on_change`
    /// is one.
    #[must_use = "dropping the subscription removes the listener"]
    fn on_change(&self, listener: Rc<dyn Fn()>) -> Subscription;
}

struct RunFoldState {
    fold: RefCell<Option<RunLifecycleFold>>,
    /// The first record the bus was told of: earlier records are folded, not delivered.
    first_live: i64,
    /// The newest record the bus was told of.
    latest: Cell<i64>,
    loading: Cell<bool>,
}

impl RunFoldState {
    /// The `seq` of the last record folded, once there is a fold.
    fn folded(&self) -> Option<i64> {
        self.fold.borrow().as_ref().map(|fold| fold.seq)
    }
}

struct MemoryState {
    source: Rc<dyn LifecycleMemorySource>,
    folds: RefCell<HashMap<String, MemoryLifecycleFold>>,
    scanning: Cell<bool>,
    again: Cell<bool>,
    stop: RefCell<Subscription>,
}

/// The bus. Clones are the same bus. Whoever starts it keeps one: the stores it listens to do not.
#[derive(Clone)]
pub struct LifecycleBus(Rc<Inner>);

struct Inner {
    options: LifecycleBusOptions,
    /// Most recently used last, so eviction takes the least recently used.
    runs: RefCell<IndexMap<String, Rc<RunFoldState>>>,
    subscriptions: RefCell<Vec<LifecycleSubscription>>,
    stops: RefCell<Vec<Subscription>>,
    memory: RefCell<Option<Rc<MemoryState>>>,
    daemon_seq: Cell<i64>,
    /// Reads under way.
    pending: Cell<usize>,
    waiters: RefCell<Vec<Resolver<()>>>,
    started: Cell<bool>,
    closed: Cell<bool>,
}

impl LifecycleBus {
    pub fn new(options: LifecycleBusOptions) -> Self {
        LifecycleBus(Rc::new(Inner {
            options,
            runs: RefCell::default(),
            subscriptions: RefCell::default(),
            stops: RefCell::default(),
            memory: RefCell::default(),
            daemon_seq: Cell::new(-1),
            pending: Cell::new(0),
            waiters: RefCell::default(),
            started: Cell::new(false),
            closed: Cell::new(false),
        }))
    }

    /// Start listening to the run logs and plan journals. Records appended before this are not
    /// delivered live.
    pub fn start(&self) -> &Self {
        let own = &self.0;
        if own.started.get() || own.closed.get() {
            return self;
        }
        own.started.set(true);
        let bus = Rc::downgrade(own);
        let listen = Rc::new(move |event: &orrery_model::OrreryEvent| {
            if let Some(bus) = Self::up(&bus) {
                bus.run_record(event);
            }
        });
        let stop = own.options.events.subscribe(listen, EventFilter::default());
        own.stops.borrow_mut().push(stop);
        if let Some(plans) = &own.options.plans {
            let bus = Rc::downgrade(own);
            let listen = Rc::new(move |event: &orrery_model::PlanEvent| {
                if let Some(bus) = Self::up(&bus) {
                    bus.plan_record(event);
                }
            });
            let stop = plans.subscribe(listen, None);
            own.stops.borrow_mut().push(stop);
        }
        self
    }

    fn up(bus: &Weak<Inner>) -> Option<LifecycleBus> {
        bus.upgrade().map(LifecycleBus)
    }

    /// Read project memory's journals from now on. Returns once every journal that exists is folded
    /// (its records so far are not delivered). Records appended before it returns may be folded
    /// without being delivered; replay has them. Only the workspace's journals: a person's own
    /// memory home is not a journal of this store.
    pub async fn attach_memory(&self, source: Rc<dyn LifecycleMemorySource>) -> Result<()> {
        let own = &self.0;
        if own.memory.borrow().is_some() {
            return Err(OrreryError::plain("the lifecycle bus already reads project memory"));
        }
        if own.closed.get() {
            return Ok(());
        }
        let state = Rc::new(MemoryState {
            source: source.clone(),
            folds: RefCell::default(),
            scanning: Cell::new(false),
            again: Cell::new(false),
            stop: RefCell::new(Subscription::none()),
        });
        *own.memory.borrow_mut() = Some(state.clone());
        let changed = {
            let (bus, state) = (Rc::downgrade(own), Rc::downgrade(&state));
            Rc::new(move || {
                let (Some(bus), Some(state)) = (Self::up(&bus), state.upgrade()) else {
                    return;
                };
                if bus.begin_scan(&state) {
                    orrery_base::spawn(async move { bus.scan_memory(state, false).await });
                }
            })
        };
        *state.stop.borrow_mut() = source.on_change(changed);
        // Its own task: the first fold goes on when whoever attached memory stops waiting for it.
        let bus = self.clone();
        if bus.begin_scan(&state) {
            orrery_base::finish(async move { bus.scan_memory(state, true).await }).await;
        }
        Ok(())
    }

    /// Publish one of the daemon's own records.
    pub fn publish_daemon(&self, record: &DaemonLifecycleRecord) {
        let own = &self.0;
        if own.closed.get() {
            return;
        }
        let seq = own.daemon_seq.get() + 1;
        own.daemon_seq.set(seq);
        self.publish(LifecycleSourceKind::Daemon, "daemon", seq, map_daemon_record(record));
    }

    /// Every delivery of a durable log after `after`, as `replay_lifecycle` makes it.
    pub async fn replay(&self, log: &LifecycleLog, after: Option<&LifecycleCursor>) -> Result<Vec<LifecycleDelivery>> {
        let own = &self.0;
        let sources = LifecycleReplaySources {
            events: own.options.events.clone(),
            plans: own.options.plans.clone(),
            memory: own.memory.borrow().as_ref().map(|memory| memory.source.journal()),
        };
        replay_lifecycle(&sources, log, after, &mut |refusal| self.refused(refusal)).await
    }

    /// Deliver to `consumer` from now on, holding at most `capacity` deliveries for it.
    pub fn subscribe(
        &self,
        consumer: Rc<dyn LifecycleConsumer>,
        capacity: Option<usize>,
    ) -> Result<LifecycleSubscription> {
        let own = &self.0;
        let limits = &own.options.limits;
        if own.closed.get() {
            return Err(OrreryError::plain("the lifecycle bus is closed"));
        }
        if own.subscriptions.borrow().len() >= limits.subscriptions {
            return Err(OrreryError::plain(format!(
                "the lifecycle bus takes at most {} subscriptions",
                limits.subscriptions
            )));
        }
        let bus = Rc::downgrade(own);
        let options = LifecycleSubscriptionOptions {
            capacity: capacity.unwrap_or(limits.queue).min(limits.queue),
            replay: {
                let bus = bus.clone();
                Rc::new(move |log| {
                    let bus = Self::up(&bus);
                    Box::pin(async move {
                        match bus {
                            Some(bus) => bus.replay(&log, None).await,
                            None => Err(OrreryError::plain("the lifecycle bus is closed")),
                        }
                    })
                })
            },
            problem: {
                let bus = bus.clone();
                Rc::new(move |message, cause| {
                    if let Some(bus) = Self::up(&bus) {
                        bus.problem(LifecycleProblem {
                            message,
                            cause,
                            ..LifecycleProblem::default()
                        });
                    }
                })
            },
            changed: {
                let bus = bus.clone();
                Rc::new(move || {
                    if let Some(bus) = Self::up(&bus) {
                        bus.wake();
                    }
                })
            },
        };
        let slot = Rc::new(RefCell::new(None::<LifecycleSubscription>));
        let detach = {
            let slot = slot.clone();
            move || {
                let subscription = slot.borrow_mut().take();
                if let (Some(bus), Some(subscription)) = (Self::up(&bus), subscription) {
                    bus.0
                        .subscriptions
                        .borrow_mut()
                        .retain(|other| !other.same_as(&subscription));
                }
            }
        };
        let subscription = LifecycleSubscription::new(consumer, options, detach);
        *slot.borrow_mut() = Some(subscription.clone());
        own.subscriptions.borrow_mut().push(subscription.clone());
        Ok(subscription)
    }

    /// Returns once every record the bus has been told of is mapped and every subscription has
    /// handed on all it holds. For tests and orderly shutdown; it waits on work, never on a clock.
    pub async fn settled(&self) {
        let own = &self.0;
        while own.pending.get() > 0
            || own
                .subscriptions
                .borrow()
                .iter()
                .any(|subscription| !subscription.idle())
        {
            let (woken, resolver) = Promise::with_resolver();
            own.waiters.borrow_mut().push(resolver);
            woken.await;
        }
    }

    /// Stop listening and close every subscription.
    pub fn close(&self) {
        let own = &self.0;
        if own.closed.replace(true) {
            return;
        }
        let stops = own.stops.take();
        drop(stops);
        if let Some(memory) = own.memory.borrow().as_ref() {
            memory.stop.replace(Subscription::none()).end();
        }
        let subscriptions = own.subscriptions.borrow().clone();
        for subscription in subscriptions {
            subscription.close();
        }
        own.runs.borrow_mut().clear();
        self.wake();
    }

    fn run_record(&self, event: &orrery_model::OrreryEvent) {
        let own = &self.0;
        if own.closed.get() {
            return;
        }
        let event: OrreryEvent = match typed(event) {
            Ok(event) => event,
            Err(cause) => {
                return self.problem(LifecycleProblem {
                    message: "a run's record could not be read".to_owned(),
                    cause: Some(cause),
                    ..LifecycleProblem::default()
                });
            }
        };
        let run_id = &event.run_id;
        let known = own.runs.borrow_mut().shift_remove(run_id);
        let Some(state) = known else {
            let state = Rc::new(RunFoldState {
                fold: RefCell::new(None),
                first_live: event.seq,
                latest: Cell::new(event.seq),
                loading: Cell::new(false),
            });
            own.runs.borrow_mut().insert(run_id.clone(), state.clone());
            self.evict_runs();
            self.load_run(run_id, state);
            return;
        };
        own.runs.borrow_mut().insert(run_id.clone(), state.clone());
        state.latest.set(state.latest.get().max(event.seq));
        if state.loading.get() {
            return;
        }
        let folded = state.folded().unwrap_or(-1);
        if event.seq <= folded {
            return;
        }
        if event.seq == folded + 1 {
            self.apply_run(run_id, &state, &event);
        } else {
            self.load_run(run_id, state);
        }
    }

    /// Read `run_id`'s log from where its fold stands up to the newest record the bus was told of.
    fn load_run(&self, run_id: &str, state: Rc<RunFoldState>) {
        state.loading.set(true);
        self.0.pending.set(self.0.pending.get() + 1);
        let (bus, run_id) = (self.clone(), run_id.to_owned());
        orrery_base::spawn(async move {
            if let Err(cause) = bus.read_run(&run_id, &state).await {
                bus.0.runs.borrow_mut().shift_remove(&run_id);
                bus.problem(LifecycleProblem {
                    message: format!("run {run_id}: its log could not be read"),
                    log: Some(LifecycleLog::run(run_id)),
                    cause: Some(cause),
                    ..LifecycleProblem::default()
                });
            }
            state.loading.set(false);
            bus.0.pending.set(bus.0.pending.get() - 1);
            bus.wake();
        });
    }

    async fn read_run(&self, run_id: &str, state: &RunFoldState) -> Result<()> {
        let events = &self.0.options.events;
        loop {
            let folded = state.folded();
            let before = folded.unwrap_or(-1);
            let records = match folded {
                Some(seq) => {
                    let range = EventRange {
                        after: Some(seq),
                        ..EventRange::default()
                    };
                    events.read_range(run_id, range).await?
                }
                None => events.read(run_id).await?,
            };
            state
                .fold
                .borrow_mut()
                .get_or_insert_with(|| RunLifecycleFold::new(run_id));
            for record in records {
                let record: OrreryEvent = typed(&record)?;
                if record.seq <= state.folded().unwrap_or(-1) {
                    continue;
                }
                if !self.apply_run(run_id, state, &record) {
                    return Ok(());
                }
            }
            let seq = state.folded().unwrap_or(-1);
            if seq >= state.latest.get() {
                return Ok(());
            }
            if seq == before {
                return Err(OrreryError::plain(format!(
                    "run {run_id} does not hold record {}, which was published",
                    before + 1
                )));
            }
        }
    }

    /// Fold `record` and deliver what it yields, unless it came before the bus was listening.
    fn apply_run(&self, run_id: &str, state: &RunFoldState, record: &OrreryEvent) -> bool {
        let events = match state.fold.borrow_mut().as_mut() {
            Some(fold) => map_run_event(fold, record),
            None => Ok(Vec::new()),
        };
        match events {
            Ok(events) => {
                if record.seq >= state.first_live {
                    self.publish(LifecycleSourceKind::Run, run_id, record.seq, events);
                }
                true
            }
            Err(cause) => {
                self.0.runs.borrow_mut().shift_remove(run_id);
                self.problem(LifecycleProblem {
                    message: format!("run {run_id}: record {} could not be mapped", record.seq),
                    log: Some(LifecycleLog::run(run_id)),
                    cause: Some(cause),
                    ..LifecycleProblem::default()
                });
                false
            }
        }
    }

    fn evict_runs(&self) {
        let limit = self.0.options.limits.run_folds;
        let mut runs = self.0.runs.borrow_mut();
        let mut over = runs.len().saturating_sub(limit);
        if over > 0 {
            runs.retain(|_, state| {
                let evict = over > 0 && !state.loading.get();
                over -= usize::from(evict);
                !evict
            });
        }
    }

    fn plan_record(&self, event: &orrery_model::PlanEvent) {
        if self.0.closed.get() {
            return;
        }
        match typed::<PlanEvent>(event) {
            Ok(event) => self.publish(
                LifecycleSourceKind::Plan,
                &event.plan_id,
                event.seq,
                map_plan_event(&event),
            ),
            Err(cause) => self.problem(LifecycleProblem {
                message: "a plan's record could not be read".to_owned(),
                cause: Some(cause),
                ..LifecycleProblem::default()
            }),
        }
    }

    /// Whether a scan starts now. One at a time: a change while one is under way has it look again.
    fn begin_scan(&self, state: &MemoryState) -> bool {
        if state.scanning.replace(true) {
            state.again.set(true);
            return false;
        }
        self.0.pending.set(self.0.pending.get() + 1);
        true
    }

    /// Read every memory journal past its fold; `initial` folds without delivering.
    async fn scan_memory(&self, state: Rc<MemoryState>, initial: bool) {
        let own = &self.0;
        if let Err(cause) = self.scan_journals(&state, initial).await {
            self.problem(LifecycleProblem {
                message: "memory journals could not be listed".to_owned(),
                cause: Some(cause),
                ..LifecycleProblem::default()
            });
        }
        state.scanning.set(false);
        own.pending.set(own.pending.get() - 1);
        self.wake();
    }

    async fn scan_journals(&self, state: &MemoryState, initial: bool) -> Result<()> {
        let journal = state.source.journal();
        let mut silent = initial;
        loop {
            state.again.set(false);
            for journal_id in journal.list().await? {
                if self.0.closed.get() {
                    return Ok(());
                }
                if let Err(cause) = self.scan_journal(state, &*journal, &journal_id, silent).await {
                    state.folds.borrow_mut().remove(&journal_id);
                    self.problem(LifecycleProblem {
                        message: format!("memory journal {journal_id} could not be read"),
                        log: Some(LifecycleLog::memory(journal_id)),
                        cause: Some(cause),
                        ..LifecycleProblem::default()
                    });
                }
            }
            if !state.again.get() {
                return Ok(());
            }
            silent = false;
        }
    }

    async fn scan_journal(
        &self,
        state: &MemoryState,
        journal: &dyn MemoryJournal,
        journal_id: &str,
        silent: bool,
    ) -> Result<()> {
        for record in journal.read(journal_id).await? {
            let record: MemoryEvent = typed(&record)?;
            let events = {
                let mut folds = state.folds.borrow_mut();
                let fold = folds
                    .entry(journal_id.to_owned())
                    .or_insert_with(|| MemoryLifecycleFold::new(journal_id));
                if record.seq <= fold.seq {
                    continue;
                }
                map_memory_event(fold, &record)?
            };
            if !silent {
                self.publish(LifecycleSourceKind::Memory, journal_id, record.seq, events);
            }
        }
        Ok(())
    }

    /// Hand every subscription what one record yielded.
    fn publish(&self, source: LifecycleSourceKind, key: &str, seq: i64, events: Vec<LifecycleEvent>) {
        let deliveries = record_deliveries(source, key, seq, events, &mut |refusal| self.refused(refusal));
        for delivery in &deliveries {
            let subscriptions = self.0.subscriptions.borrow().clone();
            for subscription in subscriptions {
                subscription.offer(delivery);
            }
        }
    }

    fn refused(&self, refusal: LifecycleRefusal) {
        let cursor = refusal.cursor;
        self.problem(LifecycleProblem {
            message: format!(
                "{} from {} {} seq {} is not a valid lifecycle event",
                refusal.name, cursor.source, cursor.key, cursor.seq
            ),
            log: Some(cursor.log()),
            cursor: Some(cursor),
            cause: None,
        });
    }

    fn problem(&self, problem: LifecycleProblem) {
        if let Some(report) = &self.0.options.problem {
            report(problem);
        }
    }

    fn wake(&self) {
        for waiter in self.0.waiters.take() {
            waiter.resolve(());
        }
    }
}
