//! `EventStore`: append-only log of events, partitioned by run.
//!
//! Implementations assign `seq` (per run, gap-free, starting at 0), `id` and `at`, persist
//! atomically per append, and fan out to subscribers *after* the event is durable.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{LocalBoxFuture, Result, Subscription};

use crate::pending::{EventJournalCorrelation, OrreryEvent, OrreryEventInput};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EventFilter {
    pub run_id: Option<String>,
    pub types: Option<Vec<String>>,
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
    /// Of the `agent.update` events, only those that carry a cost (#1820). A store skips the rest,
    /// the bulk of a log, without parsing them.
    pub cost_updates_only: bool,
    /// A further test on the parsed event, for filters the store cannot see in a raw line, such as
    /// a step run id in a payload. Applied after `types`, and counted against `limit` like `types`
    /// is, so paging stays correct through it.
    pub matches: Option<Rc<dyn Fn(&OrreryEvent) -> bool>>,
}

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
    async fn read_types(&self, run_id: &str, types: &[&str]) -> Result<Vec<OrreryEvent>>;
    /// One page of the run's log, oldest first whichever direction it was taken in.
    /// Implementations may stop reading once `limit` is reached, which is what keeps a page of a
    /// long log from costing the whole log.
    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>>;
    /// The highest `seq` in the run (the timeline's cursor), or `None` when the store has no such
    /// run. Separate from the page because it is the answer regardless of any filter, and because
    /// a store can know it without materialising the log.
    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>>;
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

/// What the record of an `agent.update` with a cost always contains, for a store to pre-select on
/// before it parses. Inside a string the quotes are escaped, so agent output cannot imitate it.
pub const COST_NEEDLE: &str = r#""cost":{"#;
