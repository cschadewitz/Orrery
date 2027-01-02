//! `EventStore`: append-only log of events, partitioned by run.
//!
//! Implementations assign `seq` (per run, gap-free, starting at 0), `id` and `at`, persist
//! atomically per append, and fan out to subscribers *after* the event is durable.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{Clock, ErrorCode, Listeners, LocalBoxFuture, OrreryError, Result, Subscription, json, system_clock};
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_js::json as js;
use orrery_model::{
    AgentUpdateSummary, EventJournalCorrelation, OrreryEvent, OrreryEventInput, OrreryEventPayload, OrreryEventType,
};
use sha2::{Digest as _, Sha256};

use crate::schemas::check;
use crate::store_contracts::MAX_SAFE_INTEGER;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EventFilter {
    pub run_id: Option<String>,
    pub types: Option<Vec<OrreryEventType>>,
}

impl EventFilter {
    pub fn run(run_id: impl Into<String>) -> Self {
        EventFilter {
            run_id: Some(run_id.into()),
            types: None,
        }
    }
}

pub type EventListener = Rc<dyn Fn(&OrreryEvent)>;

/// One page of a run's log, by sequence number. `after` walks forward from a cursor and `before`
/// walks backward from one; giving both is a caller error and reads as `before`. The filters are an
/// AND and they are applied *before* `limit`, so a page is always `limit` matching events rather
/// than `limit` events of which some match.
#[derive(Clone, Default)]
pub struct EventRange {
    /// Events with `seq` greater than this, oldest first.
    pub after: Option<i64>,
    /// The `limit` events *immediately* before this `seq`, still oldest first.
    pub before: Option<i64>,
    /// With `before`: how far back to go, so only events with `seq` greater than this. A store on
    /// disk stops there, which makes "what is new since `seq`" cost the new events and not the log.
    pub since: Option<i64>,
    /// At most this many events, nearest the anchor. Unbounded when absent.
    pub limit: Option<i64>,
    /// Only these event types. Plain strings because the caller is usually a client: a type this
    /// build's engine does not emit matches nothing rather than failing.
    pub types: Option<Vec<String>>,
    /// Of the `agent.update` events, only those that carry a cost or token totals (#1820, #345). A store
    /// skips the rest, the bulk of a log, without parsing them.
    pub usage_updates_only: bool,
    /// A text in the record of every event `matches` accepts, such as an id in its payload (#2536): a
    /// store on disk skips the records without it unparsed. Only a hint, so give `matches` as well. It
    /// must need no JSON escaping.
    pub record_holds: Option<String>,
    /// A further test on the parsed event, for filters the store cannot see in a raw line, such as
    /// a step run id in a payload. Applied after `types`, and counted against `limit` like `types`
    /// is, so paging stays correct through it. A failure ends the read there, and is what the read
    /// answers: that is how a caller that has seen enough stops one.
    pub matches: Option<EventTest>,
}

/// See [`EventRange::matches`].
pub type EventTest = Rc<dyn Fn(&OrreryEvent) -> Result<bool>>;

/// Compares authenticated private command material with an event already in the journal.
pub type EquivalentEvent = Rc<dyn Fn(OrreryEvent) -> LocalBoxFuture<'static, Result<bool>>>;

/// Journal publication under the caller-held run fence and the store's append lock.
#[derive(Clone)]
pub struct DurableEventAppend {
    /// Current last sequence, or -1 for an empty run. Existing correlation is checked first.
    pub expected_seq: i64,
    pub correlation: EventJournalCorrelation,
    /// Compare authenticated private command material before replaying an existing marker.
    pub equivalent: EquivalentEvent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObservationLimits {
    pub max_events: i64,
    pub max_bytes: i64,
}

/// Internal public evidence with a bounded verifier that never hydrates private payloads.
#[derive(Clone)]
pub struct EventObservation {
    pub events: Vec<OrreryEvent>,
    verify: Rc<dyn Fn() -> LocalBoxFuture<'static, Result<()>>>,
}

impl EventObservation {
    pub fn new(events: Vec<OrreryEvent>, verify: impl Fn() -> LocalBoxFuture<'static, Result<()>> + 'static) -> Self {
        EventObservation {
            events,
            verify: Rc::new(verify),
        }
    }

    /// Re-read and sync public evidence, failing closed if the captured history changed.
    pub async fn verify_unchanged(&self) -> Result<()> {
        (self.verify)().await
    }
}

#[async_trait(?Send)]
pub trait EventStore {
    /// It keeps private payloads out of what it publishes: `instanceof ProtectedEventStore`.
    fn protects(&self) -> bool {
        false
    }
    /// `readObservation?`
    fn observations(&self) -> Option<&dyn EventObservations> {
        None
    }
    /// `synchronizeEvent?`. A caller that needs it fails closed when it is missing.
    fn event_sync(&self) -> Option<&dyn EventSync> {
        None
    }
    /// `synchronizeJournal?` and `appendDurableUnique?`. Production journal services refuse stores
    /// without durable unique publication.
    fn journal(&self) -> Option<&dyn EventJournal> {
        None
    }

    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent>;
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>>;
    /// Only the events of `types`, in order. Implementations may skip the rest without
    /// materialising them, which is what makes summary projections cheap on runs whose logs are
    /// dominated by `agent.update`.
    ///
    /// Correct for any store; override when the backing format allows skipping the other events.
    async fn read_types(&self, run_id: &str, types: &[OrreryEventType]) -> Result<Vec<OrreryEvent>> {
        let mut events = self.read(run_id).await?;
        events.retain(|event| types.contains(&event.event_type()));
        Ok(events)
    }
    /// One page of the run's log, oldest first whichever direction it was taken in.
    /// Implementations may stop reading once `limit` is reached, which is what keeps a page of a
    /// long log from costing the whole log.
    ///
    /// Correct for any store, and for an in-memory one it is also the cheap answer: the log is
    /// already a list. A store that reads from disk overrides it so the page, not the log, is what
    /// it reads.
    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
        let mut matching = Vec::new();
        for event in self.read(run_id).await? {
            if matches_range(&event, &range)? {
                matching.push(event);
            }
        }
        let limit = range
            .limit
            .map_or(usize::MAX, |limit| usize::try_from(limit).unwrap_or(0));
        if let Some(before) = range.before {
            matching.retain(|event| event.seq < before);
            matching.drain(..matching.len().saturating_sub(limit));
        } else {
            matching.retain(|event| range.after.is_none_or(|after| event.seq > after));
            matching.truncate(limit);
        }
        Ok(matching)
    }
    /// The highest `seq` in the run (the timeline's cursor), or `None` when the store has no such
    /// run. Separate from the page because it is the answer regardless of any filter, and because
    /// a store can know it without materialising the log.
    ///
    /// Correct for any store; override when the end of the log can be found without reading it.
    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        Ok(self.read(run_id).await?.last().map(|event| event.seq))
    }
    /// A stamp that changes whenever the run's log does, whoever wrote to it, found without reading
    /// the log: what `RunMemo` keeps its answers by. `None` when the store has no such run or cannot
    /// tell.
    async fn revision(&self, _run_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    /// All run ids known to the store, oldest first.
    async fn list_runs(&self) -> Result<Vec<String>>;
    /// Dropping the subscription ends it.
    #[must_use = "dropping the subscription removes the listener"]
    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription;
}

#[async_trait(?Send)]
pub trait EventObservations {
    /// Internal observation boundary: return a complete existing public history under the append
    /// lock, without taking execution authority or repairing/creating persistence. Disk stores
    /// synchronize existing bytes before returning. Missing, incomplete or over-limit histories
    /// fail with `RUN_STATE`; limits never clip the returned history. Protected stores keep
    /// payloads public; the caller authenticates private evidence separately and verifies that its
    /// observation remained stable.
    async fn read_observation(&self, run_id: &str, limits: ObservationLimits) -> Result<EventObservation>;
}

#[async_trait(?Send)]
pub trait EventSync {
    /// Internal admission boundary: verify and sync this exact existing public event without
    /// publishing, reconstructing or notifying. Protected stores return its authenticated execution
    /// original; callers must keep that result private and hold the run fence. Missing support or
    /// any mismatch must fail closed at the caller.
    async fn synchronize_event(&self, expected: &OrreryEvent) -> Result<OrreryEvent>;
}

#[async_trait(?Send)]
pub trait EventJournal {
    /// Verify and sync an existing marker; never publish, reconstruct, or notify.
    async fn synchronize_journal(&self, run_id: &str, correlation: &EventJournalCorrelation) -> Result<()>;
    async fn append_durable_unique(&self, input: OrreryEventInput, options: DurableEventAppend) -> Result<OrreryEvent>;
}

/// Whether an event passes a range's filters. The anchors and `limit` are the caller's; these are
/// not.
pub fn matches_range(event: &OrreryEvent, range: &EventRange) -> Result<bool> {
    if range
        .types
        .as_ref()
        .is_some_and(|types| !types.is_empty() && !types.iter().any(|kind| kind == event.event_type().as_str()))
    {
        return Ok(false);
    }
    if range.usage_updates_only
        && matches!(&event.payload, OrreryEventPayload::AgentUpdate(update) if !has_usage(&update.update))
    {
        return Ok(false);
    }
    if range.before.is_some() && range.since.is_some_and(|since| event.seq <= since) {
        return Ok(false);
    }
    range.matches.as_ref().map_or(Ok(true), |matches| matches(event))
}

fn has_usage(update: &AgentUpdateSummary) -> bool {
    update.cost.is_some() || update.tokens.is_some()
}

/// One of these is in the record of every `agent.update` that carries usage, for a store to pre-select
/// on before it parses. Inside a string the quotes are escaped, so agent output cannot imitate it.
pub const USAGE_NEEDLES: [&str; 2] = [r#""cost":{"#, r#""tokens":{"#];

/// What every event store does around the keeping of events: it stamps them and tells listeners.
pub struct EventPublisher {
    clock: Rc<dyn Clock>,
    listeners: Listeners<OrreryEvent>,
}

impl EventPublisher {
    pub fn new(clock: Rc<dyn Clock>) -> Self {
        EventPublisher {
            clock,
            listeners: Listeners::new(),
        }
    }

    /// The event that `input` becomes at `seq`. Choosing `seq` and writing the event are one step,
    /// so call this where they are made atomic: in memory, or on disk under a lock shared with
    /// other processes.
    pub fn stamp(&self, input: OrreryEventInput, seq: i64) -> OrreryEvent {
        let id = new_id_at(IdPrefix::Event, self.clock.now().try_into().unwrap_or(0));
        input.into_event(id, seq, self.clock.iso_now())
    }

    /// Notify only after the append has reached its promised durability boundary.
    pub fn publish(&self, event: &OrreryEvent) {
        self.listeners.emit(event);
    }

    pub fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.listeners.subscribe(move |event| {
            // As in JavaScript, an empty run id filters nothing.
            let run = filter.run_id.as_deref().unwrap_or_default();
            let wanted = (run.is_empty() || run == event.run_id)
                && filter
                    .types
                    .as_ref()
                    .is_none_or(|types| types.contains(&event.event_type()));
            if wanted {
                listener(event);
            }
        })
    }
}

fn run_state(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::RunState, message)
}

/// What an observation remembers of a history to tell later whether it is still the same.
pub(crate) fn history_digest(events: &[OrreryEvent]) -> [u8; 32] {
    let mut hash = Sha256::new();
    for event in events {
        hash.update(js::stringify(event));
        hash.update("\n");
    }
    hash.finalize().into()
}

pub(crate) fn unchanged(before: [u8; 32], now: &[OrreryEvent]) -> Result<()> {
    if history_digest(now) == before {
        return Ok(());
    }
    Err(run_state("Event observation history changed").with_details(json!({ "reason": "observation-changed" })))
}

struct InMemoryEvents {
    runs: RefCell<IndexMap<String, Vec<OrreryEvent>>>,
    publisher: EventPublisher,
}

#[derive(Clone)]
pub struct InMemoryEventStore(Rc<InMemoryEvents>);

impl Default for InMemoryEventStore {
    fn default() -> Self {
        Self::new(system_clock())
    }
}

impl InMemoryEventStore {
    pub fn new(clock: Rc<dyn Clock>) -> Self {
        InMemoryEventStore(Rc::new(InMemoryEvents {
            runs: RefCell::default(),
            publisher: EventPublisher::new(clock),
        }))
    }

    fn observation_events(&self, run_id: &str, limits: ObservationLimits) -> Result<Vec<OrreryEvent>> {
        let valid = 1..=MAX_SAFE_INTEGER;
        if !valid.contains(&limits.max_events) || !valid.contains(&limits.max_bytes) {
            return Err(run_state("Invalid event observation limits"));
        }
        let runs = self.0.runs.borrow();
        let history = runs
            .get(run_id)
            .filter(|history| !history.is_empty())
            .ok_or_else(|| run_state("Event observation requires an existing history"))?;
        if history.len() as i64 > limits.max_events {
            return Err(run_state("Event observation exceeds its event limit"));
        }
        let mut events: Vec<OrreryEvent> = Vec::new();
        let mut ids = HashSet::new();
        let mut bytes = 0;
        for raw in history {
            let event = check(raw).map_err(|_| run_state("Event observation contains an invalid record"))?;
            if event.run_id != run_id || event.seq != events.len() as i64 || !ids.insert(event.id.clone()) {
                return Err(run_state("Event observation history is inconsistent"));
            }
            bytes += js::stringify(&event).len() as i64 + 1;
            if bytes > limits.max_bytes {
                return Err(run_state("Event observation exceeds its byte limit"));
            }
            events.push(event);
        }
        Ok(events)
    }
}

#[async_trait(?Send)]
impl EventStore for InMemoryEventStore {
    fn observations(&self) -> Option<&dyn EventObservations> {
        Some(self)
    }

    fn event_sync(&self) -> Option<&dyn EventSync> {
        Some(self)
    }

    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        // No await from reading the length to pushing, so concurrent appends cannot share a seq.
        let event = {
            let mut runs = self.0.runs.borrow_mut();
            let list = runs.entry(input.run_id.clone()).or_default();
            let event = self.0.publisher.stamp(input, list.len() as i64);
            list.push(event.clone());
            event
        };
        self.0.publisher.publish(&event);
        Ok(event)
    }

    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        Ok(self.0.runs.borrow().get(run_id).cloned().unwrap_or_default())
    }

    async fn revision(&self, run_id: &str) -> Result<Option<String>> {
        let runs = self.0.runs.borrow();
        let last = runs.get(run_id).and_then(|events| events.last());
        Ok(last.map(|last| format!("{}:{}", last.seq, last.id)))
    }

    async fn list_runs(&self) -> Result<Vec<String>> {
        Ok(self.0.runs.borrow().keys().cloned().collect())
    }

    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.0.publisher.subscribe(listener, filter)
    }
}

#[async_trait(?Send)]
impl EventObservations for InMemoryEventStore {
    /// Complete isolated public evidence; this backend makes no disk-durability promise.
    async fn read_observation(&self, run_id: &str, limits: ObservationLimits) -> Result<EventObservation> {
        let events = self.observation_events(run_id, limits)?;
        let expected = history_digest(&events);
        let (store, run_id) = (self.clone(), run_id.to_owned());
        Ok(EventObservation::new(events, move || {
            let result = store
                .observation_events(&run_id, limits)
                .and_then(|now| unchanged(expected, &now));
            Box::pin(async move { result })
        }))
    }
}

#[async_trait(?Send)]
impl EventSync for InMemoryEventStore {
    /// Exact existing evidence for the memory backend; this makes no disk-durability promise.
    async fn synchronize_event(&self, expected: &OrreryEvent) -> Result<OrreryEvent> {
        let snapshot = check(expected)?;
        let runs = self.0.runs.borrow();
        let mut verified = None;
        for (seq, raw) in (0i64..).zip(runs.get(&snapshot.run_id).into_iter().flatten()) {
            let event = check(raw)?;
            if event.run_id != snapshot.run_id || event.seq != seq {
                return Err(run_state("Existing event history is inconsistent"));
            }
            if event.id != snapshot.id && event.seq != snapshot.seq {
                continue;
            }
            if verified.is_some() || event != snapshot {
                return Err(run_state("The existing event has different material"));
            }
            verified = Some(event);
        }
        verified.ok_or_else(|| run_state("The existing event is missing"))
    }
}
