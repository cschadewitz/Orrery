//! The coordinator thread journal (incubating flag `coordinator`; ADR 0014): one append-only log
//! per thread, the source of truth for the conversation, its turns, tool calls and actions.
//!
//! Every append is checked against the thread it follows (`apply_coordinator_event`) before it is
//! written, so a journal on disk always replays cleanly. The check and the write are tied by the
//! gap-free sequence number: the event is built for the `seq` the check saw, and the write refuses
//! any other, so a concurrent writer makes this append re-check rather than land unchecked (as the
//! memory journal does, memory_store.rs).
//!
//! Files on every durable backend: `<store>/coordinator/<threadId>.jsonl`, sequenced on disk by
//! `JsonlLogDir`. A new directory is one an older Orrery never opens, so no store format, epoch or
//! SQLite schema changes. With the flag off every call is refused before any I/O, so nothing is
//! created on disk.
//!
//! Reads see only committed events: a final line with no newline is an append that never returned,
//! which the next append truncates, so no reader acts on it. A line that is not a coordinator event,
//! or a journal whose opening names another thread, is refused as `COORDINATOR_INVALID`. A read
//! never creates the directory. Ordinary appends are plain (not fsynced).
//!
//! The action gate's records (`action.*`, #1885) go through `append_durable` instead: keyed by the
//! action id (and the record's kind), written under the log's lock, then the file and its directory
//! are fsynced before it returns (`JsonlLogDir::append_durable_unique`). A key already in the journal
//! is not written again: the call answers the record that is there (`fresh: false`), synced again, so
//! a caller that lost the acknowledgement of an earlier append learns it landed and does not act
//! twice. ADR 0014 acceptance requirement 6: nothing an action does happens before this returns.
//!
//! Purge is the one change that is not an append: a closed thread's events are rewritten to
//! content-free `thread.redacted` events at the same `seq` (coordinator/purge.rs in orrery-core),
//! crash-safe by rename, and the rewritten journal must replay to the closed thread with its content
//! gone.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock, ErrorCode, Json, Logger, OrreryError, Result, finish, json, node_path, system_clock};
use orrery_core::coordinator::{
    CoordinatorThreadState, apply_coordinator_event, purge_coordinator_events, purged_coordinator_thread,
    reduce_coordinator_thread,
};
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_js::json as js;
use orrery_model::features::{FeatureContext, feature_enabled_in};
use orrery_model::{COORDINATOR_THREAD_ID_SCHEMA, CoordinatorEvent, CoordinatorEventInput, CoordinatorEventPayload};
use orrery_schema::{Parse, ZodError};

use crate::jsonl_log::{DurableUniqueAppend, JsonlLogDir, Sequenced};
use crate::queue::Queues;

/// The directory under a store root that holds coordinator thread journals.
pub const COORDINATOR_JOURNAL_DIR: &str = "coordinator";

/// How many times an append re-checks after losing its sequence number to another writer.
const APPEND_ATTEMPTS: usize = 8;

/// The durable key of an action record: the action id and the record's kind (for a decision, which
/// one: an approval and its later lapse are two records of one action). One record per key. A
/// mandate's records (#1894) are keyed by the mandate id and the kind, and a use by its action too.
/// A watch's (#1895) by the watch id and the kind, a withheld fire by its fire id, and a fire by the
/// run-log event it fired for, so a fire written twice (a restart, a replay racing the live feed)
/// lands once. `None` for an event that `append_durable` does not take.
pub fn coordinator_action_key(event: &CoordinatorEventPayload) -> Option<String> {
    use CoordinatorEventPayload as P;
    let kind = event.event_type().as_str();
    Some(match event {
        P::ActionProposed(action) => format!("{}/{kind}", action.action_id),
        P::ActionDecided(action) => format!("{}/{kind}/{}", action.action_id, action.decision.as_str()),
        P::ActionStarted(action) => format!("{}/{kind}", action.action_id),
        P::ActionExecuted(action) => format!("{}/{kind}", action.action_id),
        P::ActionWithdrawn(action) => format!("{}/{kind}", action.action_id),
        P::MandateGranted(mandate) => format!("{}/{kind}", mandate.mandate_id),
        P::MandateEnded(mandate) => format!("{}/{kind}", mandate.mandate_id),
        P::MandateUsed(mandate) => format!("{}/{kind}/{}", mandate.mandate_id, mandate.action_id),
        P::WatchSet(watch) => format!("{}/{kind}", watch.watch_id),
        P::WatchEnded(watch) => format!("{}/{kind}", watch.watch_id),
        P::WatchFired(watch) => format!("{}/{kind}/{}", watch.watch_id, watch.event_seq),
        P::WatchWithheld(watch) => format!("{}/{kind}/{}", watch.watch_id, watch.fire_id),
        _ => return None,
    })
}

/// What a durable append came to: the record, and whether this call wrote it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoordinatorDurableAppend {
    pub event: CoordinatorEvent,
    /// False when the journal already held a record under the key: nothing was written, it was synced.
    pub fresh: bool,
}

/// Reads one environment variable.
pub type ReadEnv = Rc<dyn Fn(&str) -> Option<String>>;

#[derive(Clone, Default)]
pub struct CoordinatorJournalOptions {
    pub clock: Option<Rc<dyn Clock>>,
    pub logger: Option<Rc<dyn Logger>>,
    /// Where the `coordinator` flag is read from; the process's environment by default.
    pub env: Option<ReadEnv>,
}

#[async_trait(?Send)]
pub trait CoordinatorJournal {
    /// Check `input` against the thread's journal and append it. A change that does not apply is
    /// refused with `COORDINATOR_INVALID` and nothing is written; a journal that kept moving under
    /// the append is `RETRY_CONFLICT`.
    async fn append(&self, thread_id: &str, input: CoordinatorEventInput) -> Result<CoordinatorEvent>;
    /// Append an action record durably, keyed by its action id (`coordinator_action_key`): checked
    /// like `append`, then flushed to disk before this returns. A record already under the key is
    /// answered as it is (`fresh: false`), never written twice.
    async fn append_durable(&self, thread_id: &str, input: CoordinatorEventInput) -> Result<CoordinatorDurableAppend>;
    /// Every event of the thread, in sequence order; none for a thread never written.
    async fn read(&self, thread_id: &str) -> Result<Vec<CoordinatorEvent>>;
    /// The journal folded into the thread.
    async fn state(&self, thread_id: &str) -> Result<CoordinatorThreadState>;
    /// The ids of the threads in this store.
    async fn list(&self) -> Result<Vec<String>>;
    /// Remove a closed thread's content from its journal. Returns how many events were rewritten; `0`
    /// when it was already purged. An open thread is refused with `COORDINATOR_INVALID`.
    async fn purge(&self, thread_id: &str) -> Result<usize>;
}

/// Losing the sequence number to another writer between the check and the write.
#[derive(Clone, Copy, Debug)]
pub struct SequenceMoved;

impl fmt::Display for SequenceMoved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the journal moved")
    }
}

impl std::error::Error for SequenceMoved {}

fn sequence_moved() -> OrreryError {
    OrreryError::foreign(SequenceMoved)
}

/// The event an append writes, for the `seq` its log is at.
pub type BuildEvent<'a> = &'a dyn Fn(i64) -> Result<CoordinatorEvent>;
/// The event a raw record is, when it has the key an append looks for.
pub type MatchEvent<'a> = &'a dyn Fn(&Json) -> Option<CoordinatorEvent>;
/// What a rewrite makes of a journal's events, or `None` to leave them.
pub type TransformEvents<'a> = &'a mut dyn FnMut(Vec<CoordinatorEvent>) -> Result<Option<Vec<CoordinatorEvent>>>;

/// Where a journal's events are kept. Validation, the flag and retry are [`JournalOver`]'s; storing
/// `build(seq)` at exactly `seq` is the backend's.
#[async_trait(?Send)]
pub trait CoordinatorLog {
    /// Persist `build(seq)` as the next event of `thread_id`.
    async fn write(&self, thread_id: &str, build: BuildEvent<'_>) -> Result<CoordinatorEvent>;
    /// Under the log's lock: answer the record `matches` finds, or persist `build(seq)` when the log's
    /// next sequence number is still `expected_seq` (else [`SequenceMoved`]); then flush.
    async fn write_durable(
        &self,
        thread_id: &str,
        expected_seq: i64,
        matches: MatchEvent<'_>,
        build: BuildEvent<'_>,
    ) -> Result<CoordinatorDurableAppend>;
    async fn read_events(&self, thread_id: &str) -> Result<Vec<CoordinatorEvent>>;
    /// Replace every event of `thread_id` with `transform(events)`, one for one at the same `seq`,
    /// atomically against appends; `None` leaves the journal untouched.
    async fn rewrite(&self, thread_id: &str, transform: TransformEvents<'_>) -> Result<()>;
    async fn keys(&self) -> Result<Vec<String>>;
}

fn invalid(message: impl AsRef<str>, thread_id: &str) -> OrreryError {
    OrreryError::new(ErrorCode::CoordinatorInvalid, message).with_details(json!({ "threadId": thread_id }))
}

/// A coordinator journal over one kind of log.
pub struct JournalOver<L>(Rc<Checked<L>>);

struct Checked<L> {
    log: L,
    /// This process's appends to one thread take turns, from the check to the write, so an append
    /// only ever re-checks because another process wrote. TypeScript lets them race each other, and
    /// ten at once can use up the attempts of the last.
    turns: Queues,
    clock: Rc<dyn Clock>,
    env: Option<ReadEnv>,
}

impl<L: CoordinatorLog> JournalOver<L> {
    pub fn new(log: L, options: CoordinatorJournalOptions) -> Self {
        JournalOver(Rc::new(Checked {
            log,
            turns: Queues::default(),
            clock: options.clock.unwrap_or_else(system_clock),
            env: options.env,
        }))
    }

    pub fn log(&self) -> &L {
        &self.0.log
    }
}

impl<L: CoordinatorLog> Checked<L> {
    fn enabled(&self) -> Result<()> {
        let read = self.env.as_deref();
        let context = FeatureContext {
            env: read.map(|read| read as &dyn Fn(&str) -> Option<String>),
            ..Default::default()
        };
        if feature_enabled_in("coordinator", &context) {
            return Ok(());
        }
        Err(OrreryError::new(
            ErrorCode::NotSupported,
            "the coordinator is off (incubating flag `coordinator`)",
        ))
    }

    fn check(&self, thread_id: &str) -> Result<()> {
        self.enabled()?;
        if COORDINATOR_THREAD_ID_SCHEMA.accepts(&thread_id.into()) {
            return Ok(());
        }
        Err(invalid(
            format!("\"{thread_id}\" is not a coordinator thread id"),
            thread_id,
        ))
    }

    async fn read(&self, thread_id: &str) -> Result<Vec<CoordinatorEvent>> {
        self.check(thread_id)?;
        self.log
            .read_events(thread_id)
            .await
            .map_err(|error| match error.downcast_ref::<ZodError>() {
                Some(cause) => invalid(
                    format!("coordinator thread {thread_id} holds a line that is not an event"),
                    thread_id,
                )
                .with_cause(cause.clone()),
                None => error,
            })
    }

    async fn state(&self, thread_id: &str) -> Result<CoordinatorThreadState> {
        let state = replay(&self.read(thread_id).await?)?;
        opens_itself(&state, thread_id)?;
        Ok(state)
    }

    /// `input` as the event `current` takes next: in the schema's shape, and allowed by the thread.
    fn next(
        &self,
        thread_id: &str,
        input: &CoordinatorEventInput,
        current: &CoordinatorThreadState,
    ) -> Result<CoordinatorEvent> {
        let id = new_id_at(
            IdPrefix::CoordinatorEvent,
            u64::try_from(self.clock.now()).unwrap_or_default(),
        );
        let event = input.clone().into_event(id, current.next_seq, self.clock.iso_now());
        let event = CoordinatorEvent::parse(&js::to_value(&event))
            .map_err(|error| invalid(format!("not a coordinator event: {error}"), thread_id))?;
        apply_coordinator_event(current, &event)?;
        Ok(event)
    }

    async fn append(&self, thread_id: &str, input: CoordinatorEventInput) -> Result<CoordinatorEvent> {
        self.check(thread_id)?;
        match &input.payload {
            CoordinatorEventPayload::ThreadRedacted(_) => {
                return Err(invalid(
                    "a thread.redacted event is written by a purge, never appended",
                    thread_id,
                ));
            }
            CoordinatorEventPayload::ThreadOpened(opened) if opened.thread_id != thread_id => {
                return Err(invalid("a thread is opened in its own journal", thread_id));
            }
            _ => {}
        }
        for _ in 0..APPEND_ATTEMPTS {
            let current = self.state(thread_id).await?;
            let event = self.next(thread_id, &input, &current)?;
            let build = |seq| {
                if seq == event.seq {
                    Ok(event.clone())
                } else {
                    Err(sequence_moved())
                }
            };
            match self.log.write(thread_id, &build).await {
                Err(error) if error.downcast_ref::<SequenceMoved>().is_some() => {}
                written => return written,
            }
        }
        Err(kept_moving(thread_id))
    }

    async fn append_durable(&self, thread_id: &str, input: CoordinatorEventInput) -> Result<CoordinatorDurableAppend> {
        self.check(thread_id)?;
        let Some(key) = coordinator_action_key(&input.payload) else {
            return Err(invalid(
                format!("a {} event has no durable key", input.event_type().as_str()),
                thread_id,
            ));
        };
        let has_key = |event: &CoordinatorEvent| coordinator_action_key(&event.payload).as_deref() == Some(&key);
        let matches = |raw: &Json| CoordinatorEvent::parse(raw).ok().filter(has_key);
        for _ in 0..APPEND_ATTEMPTS {
            let events = self.read(thread_id).await?;
            let already = events.iter().any(has_key);
            let current = replay(&events)?;
            let event = if already {
                None
            } else {
                opens_itself(&current, thread_id)?;
                Some(self.next(thread_id, &input, &current)?)
            };
            // The key was not in the journal this attempt read, and the journal moved since.
            let build = |seq| {
                event
                    .clone()
                    .filter(|event| event.seq == seq)
                    .ok_or_else(sequence_moved)
            };
            match self
                .log
                .write_durable(thread_id, current.next_seq, &matches, &build)
                .await
            {
                Err(error) if error.downcast_ref::<SequenceMoved>().is_some() => {}
                written => return written,
            }
        }
        Err(kept_moving(thread_id))
    }

    async fn purge(&self, thread_id: &str) -> Result<usize> {
        self.check(thread_id)?;
        let mut count = 0;
        let mut transform = |events: Vec<CoordinatorEvent>| {
            let state = replay(&events)?;
            opens_itself(&state, thread_id)?;
            let purged_at = self.clock.iso_now();
            // Refuses an open thread.
            let (Some(purged), Some(before)) = (purge_coordinator_events(&events, &purged_at)?, state.thread) else {
                return Ok(None);
            };
            // A purge removes content and changes nothing else a reader sees.
            if replay(&purged)?.thread != Some(purged_coordinator_thread(&before, &purged_at)) {
                return Err(OrreryError::new(
                    ErrorCode::Internal,
                    format!("coordinator thread {thread_id}: the purged journal does not replay"),
                )
                .with_details(json!({ "threadId": thread_id })));
            }
            count = purged.len();
            Ok(Some(purged))
        };
        self.log.rewrite(thread_id, &mut transform).await?;
        Ok(count)
    }
}

fn replay(events: &[CoordinatorEvent]) -> Result<CoordinatorThreadState> {
    reduce_coordinator_thread(events, CoordinatorThreadState::default())
}

/// A journal answers only for the thread it is named after, so no copied file lends its owner.
fn opens_itself(state: &CoordinatorThreadState, thread_id: &str) -> Result<()> {
    match &state.thread {
        Some(thread) if thread.id != thread_id => Err(invalid(
            format!("coordinator journal {thread_id} opens thread {}", thread.id),
            thread_id,
        )),
        _ => Ok(()),
    }
}

fn kept_moving(thread_id: &str) -> OrreryError {
    OrreryError::new(
        ErrorCode::RetryConflict,
        format!("coordinator thread {thread_id} kept moving under this append; try again"),
    )
    .with_details(json!({ "threadId": thread_id }))
}

#[async_trait(?Send)]
impl<L: CoordinatorLog + 'static> CoordinatorJournal for JournalOver<L> {
    async fn append(&self, thread_id: &str, input: CoordinatorEventInput) -> Result<CoordinatorEvent> {
        let (journal, thread_id) = (self.0.clone(), thread_id.to_owned());
        finish(async move { journal.turns.run(&thread_id, journal.append(&thread_id, input)).await }).await
    }

    async fn append_durable(&self, thread_id: &str, input: CoordinatorEventInput) -> Result<CoordinatorDurableAppend> {
        let (journal, thread_id) = (self.0.clone(), thread_id.to_owned());
        finish(async move {
            let append = journal.append_durable(&thread_id, input);
            journal.turns.run(&thread_id, append).await
        })
        .await
    }

    async fn read(&self, thread_id: &str) -> Result<Vec<CoordinatorEvent>> {
        self.0.read(thread_id).await
    }

    async fn state(&self, thread_id: &str) -> Result<CoordinatorThreadState> {
        self.0.state(thread_id).await
    }

    async fn list(&self) -> Result<Vec<String>> {
        self.0.enabled()?;
        let mut keys = self.0.log.keys().await?;
        keys.retain(|key| COORDINATOR_THREAD_ID_SCHEMA.accepts(&key.as_str().into()));
        Ok(keys)
    }

    async fn purge(&self, thread_id: &str) -> Result<usize> {
        let (journal, thread_id) = (self.0.clone(), thread_id.to_owned());
        finish(async move { journal.purge(&thread_id).await }).await
    }
}

/// Every event in this process, and the keys of the durable appends that were flushed.
#[derive(Default)]
pub struct InMemoryCoordinatorLog {
    journals: RefCell<BTreeMap<String, Vec<CoordinatorEvent>>>,
    /// In order, a re-answered key again: for tests.
    flushed: RefCell<Vec<String>>,
}

impl InMemoryCoordinatorLog {
    pub fn flushed(&self) -> Vec<String> {
        self.flushed.borrow().clone()
    }

    fn push(&self, thread_id: &str, build: BuildEvent<'_>) -> Result<CoordinatorEvent> {
        let mut journals = self.journals.borrow_mut();
        let list = journals.get(thread_id).map_or(0, Vec::len);
        let event = build(list as i64)?;
        journals.entry(thread_id.to_owned()).or_default().push(event.clone());
        Ok(event)
    }

    fn events(&self, thread_id: &str) -> Vec<CoordinatorEvent> {
        self.journals.borrow().get(thread_id).cloned().unwrap_or_default()
    }

    fn flush(&self, event: &CoordinatorEvent) {
        self.flushed.borrow_mut().extend(coordinator_action_key(&event.payload));
    }
}

#[async_trait(?Send)]
impl CoordinatorLog for InMemoryCoordinatorLog {
    async fn write(&self, thread_id: &str, build: BuildEvent<'_>) -> Result<CoordinatorEvent> {
        self.push(thread_id, build)
    }

    async fn write_durable(
        &self,
        thread_id: &str,
        expected_seq: i64,
        matches: MatchEvent<'_>,
        build: BuildEvent<'_>,
    ) -> Result<CoordinatorDurableAppend> {
        let events = self.events(thread_id);
        if let Some(event) = events.iter().find_map(|event| matches(&js::to_value(event))) {
            self.flush(&event);
            return Ok(CoordinatorDurableAppend { event, fresh: false });
        }
        if events.len() as i64 != expected_seq {
            return Err(sequence_moved());
        }
        let event = self.push(thread_id, build)?;
        self.flush(&event);
        Ok(CoordinatorDurableAppend { event, fresh: true })
    }

    async fn read_events(&self, thread_id: &str) -> Result<Vec<CoordinatorEvent>> {
        Ok(self.events(thread_id))
    }

    async fn rewrite(&self, thread_id: &str, transform: TransformEvents<'_>) -> Result<()> {
        if let Some(replaced) = transform(self.events(thread_id))? {
            self.journals.borrow_mut().insert(thread_id.to_owned(), replaced);
        }
        Ok(())
    }

    async fn keys(&self) -> Result<Vec<String>> {
        Ok(self.journals.borrow().keys().cloned().collect())
    }
}

pub type InMemoryCoordinatorJournal = JournalOver<InMemoryCoordinatorLog>;

impl InMemoryCoordinatorJournal {
    pub fn in_memory(options: CoordinatorJournalOptions) -> Self {
        JournalOver::new(InMemoryCoordinatorLog::default(), options)
    }

    /// The keys of the durable appends that were flushed, in order (a re-answered key again): for tests.
    pub fn flushed(&self) -> Vec<String> {
        self.log().flushed()
    }
}

impl Sequenced for CoordinatorEvent {
    fn seq(&self) -> i64 {
        self.seq
    }
}

/// `<dir>/coordinator/<threadId>.jsonl`, one JSON event per line.
pub struct JsonlCoordinatorLog(JsonlLogDir);

impl JsonlCoordinatorLog {
    /// Touches nothing on disk; the directory is made by the first append the flag allows.
    pub fn new(dir: &str, logger: Option<Rc<dyn Logger>>) -> Self {
        JsonlCoordinatorLog(JsonlLogDir::logged(
            node_path::join(&[dir, COORDINATOR_JOURNAL_DIR]),
            logger,
        ))
    }
}

fn parse_event(raw: Json) -> Result<CoordinatorEvent> {
    Ok(CoordinatorEvent::parse(&raw)?)
}

#[async_trait(?Send)]
impl CoordinatorLog for JsonlCoordinatorLog {
    async fn write(&self, thread_id: &str, build: BuildEvent<'_>) -> Result<CoordinatorEvent> {
        self.0.append(thread_id, build).await
    }

    async fn write_durable(
        &self,
        thread_id: &str,
        expected_seq: i64,
        matches: MatchEvent<'_>,
        build: BuildEvent<'_>,
    ) -> Result<CoordinatorDurableAppend> {
        let append = DurableUniqueAppend {
            expected_seq,
            stale: Some(Box::new(sequence_moved)),
            find_existing: async |raw: Json| Ok(matches(&raw)),
            build: async |seq| build(seq),
        };
        let written = self.0.append_durable_unique(thread_id, append).await?;
        Ok(CoordinatorDurableAppend {
            event: written.record,
            fresh: written.fresh,
        })
    }

    async fn read_events(&self, thread_id: &str) -> Result<Vec<CoordinatorEvent>> {
        self.0.read_committed(thread_id, parse_event).await
    }

    async fn rewrite(&self, thread_id: &str, transform: TransformEvents<'_>) -> Result<()> {
        self.0.rewrite(thread_id, parse_event, transform).await?;
        Ok(())
    }

    async fn keys(&self) -> Result<Vec<String>> {
        self.0.keys().await
    }
}

pub type JsonlCoordinatorJournal = JournalOver<JsonlCoordinatorLog>;

impl JsonlCoordinatorJournal {
    /// The journals under the store directory `dir`.
    pub fn on_disk(dir: &str, options: CoordinatorJournalOptions) -> Self {
        JournalOver::new(JsonlCoordinatorLog::new(dir, options.logger.clone()), options)
    }
}
