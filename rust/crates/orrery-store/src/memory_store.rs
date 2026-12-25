//! The memory journal (#1394, experimental flag `project-memory`; ADR 0012): the append-only log of
//! every change to project memory, one log per journal id (a workspace identity, or later the
//! daemon owner's user-memory home).
//!
//! Every append is checked against the entries it follows ([`apply_memory_event`]) before it is
//! written, so a journal on disk always replays cleanly. The check and the write are tied by the
//! gap-free sequence number: the event is built for the `seq` the check saw, and the write refuses
//! any other, so a concurrent writer makes this append re-check rather than land unchecked.
//!
//! Files on every durable backend: `<store>/memory/<journalId>.jsonl`, sequenced on disk by
//! `JsonlLogDir`, also on a store whose metadata is in SQLite. A new table there would need a
//! schema migration, and a released Orrery refuses a database newer than its own schema; a new
//! directory is one an older Orrery never opens. Nothing reads or writes this journal unless the
//! flag is on.
//!
//! Purge (#1394) is the one change that is not an append: it rewrites each event that carries a
//! forgotten entry's content to a content-free `memory.redacted` event at the same `seq`, and
//! checks that the rewritten journal replays to exactly the state it had before.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock, ErrorCode, Json, Logger, OrreryError, Result, finish, json, node_path};
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_core::memory::{MemoryState, apply_memory_event, redact_memory_event, reduce_memory};
use orrery_model::generated::model_memory_events::MemoryEventMemoryRedacted;
use orrery_model::{MemoryEntry, MemoryEvent, MemoryEventInput, MemoryEventPayload, MemoryEventType};

use crate::event_log::{APPEND_ATTEMPTS, EventFiles, EventLog, EventsInMemory, sequence_moved, unless_moved};
use crate::execution_store::Redactor;
use crate::jsonl_log::{Appended, Sequenced};
use crate::memory_usage::{FileMemoryUsage, InMemoryMemoryUsage, MemoryUsageLog};
use crate::queue::Queues;
use crate::schemas::{check, parse};

/// The directory under a store root that holds memory journals.
pub const MEMORY_JOURNAL_DIR: &str = "memory";
/// Under it, the read counters (#1404), one file per journal (memory_usage.rs).
pub const MEMORY_USAGE_DIR: &str = "usage";

/// A last check, called under a journal's write lock with the event built and nothing written yet:
/// the last point a write can still be refused. An error refuses it, and then nothing is written.
pub type WriteGuard = Rc<dyn Fn() -> Result<()>>;

pub(crate) fn run_guard(guard: Option<&WriteGuard>) -> Result<()> {
    guard.map_or(Ok(()), |guard| guard())
}

#[derive(Clone, Default)]
pub struct MemoryAppendOptions {
    /// Secret values this write must not keep, in the same shape run redaction takes
    /// (`ExecutionSensitivity.secrets`): the resolved secrets of the run or session the memory came
    /// from, nested values and numbers or booleans included, redacted exactly as that run's records
    /// are (`redact_execution_value`). Each occurrence in the event's text (an entry's text, why
    /// and source quotes, a stale mark's or level move's reason) becomes `[REDACTED]` before the
    /// event is checked or written.
    ///
    /// Ids, topics, refs, owners and places are trusted metadata and are not scanned: the caller
    /// (#1395) must not put a secret in one, and must enforce that before it enables writes.
    pub secrets: Vec<Json>,
    /// #1401: an agent's proposal whose call, turn or opt-in ended while the append waited in line
    /// is refused here.
    pub guard: Option<WriteGuard>,
}

/// What an append that happens once per key did.
#[derive(Clone, Debug, PartialEq)]
pub struct UniqueAppend<T> {
    pub event: T,
    /// False when the event was already there and was only synced again.
    pub fresh: bool,
}

#[async_trait(?Send)]
pub trait MemoryJournal {
    /// Check `input` against the journal's current entries and append it, with `options.secrets`
    /// redacted from its text. A change that does not apply is refused with `MEMORY_INVALID` and
    /// nothing is written.
    async fn append(
        &self,
        journal_id: &str,
        input: MemoryEventInput,
        options: MemoryAppendOptions,
    ) -> Result<MemoryEvent>;
    /// Append one consolidation's `memory.consolidated` event (#1402) durably and once per
    /// `input.payload.key`: on a file backend it is synced to disk before this returns. When the
    /// journal already holds an event under that key (a consolidation written but never
    /// acknowledged), nothing is appended: that event is synced again and returned with `fresh:
    /// false`. Otherwise the event is checked and appended as `append` does, `options.guard` running
    /// under the lock just before the write.
    async fn append_consolidation(
        &self,
        journal_id: &str,
        input: MemoryEventInput,
        options: MemoryAppendOptions,
    ) -> Result<UniqueAppend<MemoryEvent>>;
    /// Every event of `journal_id`, in sequence order; empty for a journal never written.
    async fn read(&self, journal_id: &str) -> Result<Vec<MemoryEvent>>;
    /// The journal folded into its current entries.
    async fn state(&self, journal_id: &str) -> Result<MemoryState>;
    /// The ids of the journals in this store.
    async fn list(&self) -> Result<Vec<String>>;
    /// Remove the content of `entry_id`, which must already be forgotten, from the stored journal:
    /// its add, and the reasons of its stale marks and level moves, become `memory.redacted` events
    /// at the same `seq`, holding ids, levels, times and actors only. Returns how many events were
    /// rewritten; `0` when there was nothing left to remove, and the journal is not touched. An
    /// entry that is not forgotten is refused with `MEMORY_INVALID`.
    async fn purge(&self, journal_id: &str, entry_id: &str) -> Result<usize>;
    /// How often each entry was read (#1404): kept beside the journal, never in it, so a brief or a
    /// search does not append an event (memory_usage.rs).
    fn usage(&self) -> Rc<dyn MemoryUsageLog>;
}

impl Sequenced for MemoryEvent {
    fn seq(&self) -> i64 {
        self.seq
    }
}

fn invalid(message: impl AsRef<str>, details: Json) -> OrreryError {
    OrreryError::new(ErrorCode::MemoryInvalid, message).with_details(details)
}

/// A journal id: a workspace identity (UUID) or another opaque id; never a path. One portable
/// spelling, so a journal id names the same file on every volume: lower case only (a
/// case-insensitive volume would open `Ws` and `ws` as one file).
pub(crate) fn is_journal_id(journal_id: &str) -> bool {
    let plain = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    let bytes = journal_id.as_bytes();
    bytes.first().is_some_and(plain)
        && bytes.len() <= 128
        && bytes.iter().all(|byte| plain(byte) || matches!(byte, b'_' | b'-'))
}

/// The names Windows reserves for devices (`con`, `nul`, `com1`, ...), which it opens whatever the
/// extension.
fn is_windows_device(name: &str) -> bool {
    let numbered = |name: &str| {
        let number = name.strip_prefix("com").or_else(|| name.strip_prefix("lpt"));
        number.is_some_and(|number| matches!(number.as_bytes(), [b'0'..=b'9']))
    };
    matches!(name, "con" | "prn" | "aux" | "nul") || numbered(name)
}

fn check_journal_id(journal_id: &str) -> Result<()> {
    if is_journal_id(journal_id) && !is_windows_device(journal_id) {
        return Ok(());
    }
    let message = format!("\"{journal_id}\" is not a memory journal id (lower-case letters, digits, \"_\" and \"-\")");
    Err(invalid(message, json!({ "journalId": journal_id })))
}

/// The one event type that only a purge writes. The input type has it, but a redacted add would put a
/// content-free placeholder in the journal.
fn refuse_purge_only(journal_id: &str, payload: &MemoryEventPayload) -> Result<()> {
    let kind = payload.event_type();
    if kind != MemoryEventType::MemoryRedacted {
        return Ok(());
    }
    let kind = kind.as_str();
    Err(invalid(
        format!("a {kind} event is written by a purge, never appended"),
        json!({ "journalId": journal_id, "type": kind }),
    ))
}

/// `input` with every occurrence of a secret in its text replaced by `[REDACTED]`, by the redaction
/// run records get (`redact_execution_value`, over the same `secrets`).
pub fn redact_memory_text(mut input: MemoryEventInput, secrets: &[Json]) -> MemoryEventInput {
    if secrets.is_empty() {
        return input;
    }
    let redactor = Redactor::new(secrets);
    let redact = |text: &mut String| *text = redactor.text(text);
    let redact_entry = |entry: &mut MemoryEntry| {
        redact(&mut entry.text);
        entry.why.iter_mut().for_each(redact);
        entry
            .sources
            .iter_mut()
            .filter_map(|source| source.quote.as_mut())
            .for_each(redact);
    };
    match &mut input.payload {
        MemoryEventPayload::MemoryAdded(added) => redact_entry(&mut added.entry),
        MemoryEventPayload::MemoryConsolidated(consolidated) => consolidated.entries.iter_mut().for_each(redact_entry),
        MemoryEventPayload::MemoryMarkedStale(marked) => redact(&mut marked.reason),
        MemoryEventPayload::MemoryLevelMoved(moved) => redact(&mut moved.reason),
        MemoryEventPayload::MemoryActivated(_)
        | MemoryEventPayload::MemoryConfirmed(_)
        | MemoryEventPayload::MemorySuperseded(_)
        | MemoryEventPayload::MemoryHeld(_)
        | MemoryEventPayload::MemoryForgotten(_)
        | MemoryEventPayload::MemoryRedacted(_) => {}
    }
    input
}

struct Journal<L> {
    log: L,
    usage: Rc<dyn MemoryUsageLog>,
    clock: Rc<dyn Clock>,
    /// This journal's appends take turns, from the check to the write, as the view journal's do, so an
    /// append only checks again because another process wrote. TypeScript lets them race each other,
    /// and enough of them at once can use up the attempts of the last.
    turns: Queues,
}

impl<L: EventLog<MemoryEvent>> Journal<L> {
    async fn state(&self, journal_id: &str) -> Result<MemoryState> {
        reduce_memory(&self.log.read(journal_id).await?, &MemoryState::default())
    }

    /// What `input` becomes as the next event after `current`.
    fn event(&self, input: &MemoryEventInput, current: &MemoryState) -> Result<MemoryEvent> {
        let id = new_id_at(IdPrefix::MemoryEvent, self.clock.now().try_into().unwrap_or(0));
        check(&input.clone().into_event(id, current.next_seq, self.clock.iso_now()))
    }

    async fn append(
        &self,
        journal_id: &str,
        input: MemoryEventInput,
        options: MemoryAppendOptions,
    ) -> Result<MemoryEvent> {
        let input = redact_memory_text(input, &options.secrets);
        for _ in 0..APPEND_ATTEMPTS {
            let current = self.state(journal_id).await?;
            let event = self.event(&input, &current)?;
            refuse_purge_only(journal_id, &event.payload)?;
            apply_memory_event(&current, &event)?; // nothing is written when it does not apply
            let build = |seq| place(event, seq, options.guard.as_ref());
            if let Some(event) = unless_moved(self.log.append(journal_id, build).await)? {
                return Ok(event);
            }
        }
        Err(kept_moving(journal_id))
    }

    async fn append_consolidation(
        &self,
        journal_id: &str,
        input: MemoryEventInput,
        options: MemoryAppendOptions,
    ) -> Result<UniqueAppend<MemoryEvent>> {
        let MemoryEventPayload::MemoryConsolidated(consolidated) = &input.payload else {
            return Err(invalid(
                "only a consolidation is appended once by its key",
                json!({ "journalId": journal_id }),
            ));
        };
        let key = consolidated.key.clone();
        let input = redact_memory_text(input, &options.secrets);
        let existing = |event: &MemoryEvent| match &event.payload {
            MemoryEventPayload::MemoryConsolidated(payload) => payload.key == key,
            MemoryEventPayload::MemoryRedacted(MemoryEventMemoryRedacted::MemoryConsolidated(payload)) => {
                payload.key == key
            }
            _ => false,
        };
        for _ in 0..APPEND_ATTEMPTS {
            let current = self.state(journal_id).await?;
            let event = self.event(&input, &current)?;
            // Under a key already taken the write finds that event instead; only a new one is checked.
            if !current.consolidated.contains_key(&key) {
                apply_memory_event(&current, &event)?;
            }
            let build = |seq| place(event, seq, options.guard.as_ref());
            let written = self
                .log
                .append_unique(journal_id, current.next_seq, existing, build)
                .await;
            if let Some(Appended { record, fresh }) = unless_moved(written)? {
                return Ok(UniqueAppend { event: record, fresh });
            }
        }
        Err(kept_moving(journal_id))
    }

    async fn purge(&self, journal_id: &str, entry_id: &str) -> Result<usize> {
        let mut count = 0;
        self.log
            .rewrite(journal_id, |events| {
                count = 0;
                let before = reduce_memory(&events, &MemoryState::default())?;
                let details = || json!({ "journalId": journal_id, "entryId": entry_id });
                if !before.forgotten.contains_key(entry_id) {
                    return Err(invalid(
                        format!(
                            "memory journal {journal_id}: entry {entry_id} is not forgotten; forget it before \
                             purging it"
                        ),
                        details(),
                    ));
                }
                let purged_at = self.clock.iso_now();
                let purge = |event: MemoryEvent| match redact_memory_event(&event, entry_id, &purged_at) {
                    Some(redacted) => {
                        count += 1;
                        redacted
                    }
                    None => event,
                };
                let purged: Vec<_> = events.into_iter().map(purge).collect();
                if count == 0 {
                    return Ok(None);
                }
                // A purge removes content and changes nothing a reader sees.
                if reduce_memory(&purged, &MemoryState::default())? != before {
                    let message = format!("memory journal {journal_id}: purging {entry_id} would change its entries");
                    return Err(OrreryError::new(ErrorCode::Internal, message).with_details(details()));
                }
                Ok(Some(purged))
            })
            .await?;
        Ok(count)
    }
}

/// `event`, whose check saw the journal at the `seq` it carries, if it lands there and the guard lets
/// it.
fn place(event: MemoryEvent, seq: i64, guard: Option<&WriteGuard>) -> Result<MemoryEvent> {
    if seq != event.seq {
        return Err(sequence_moved());
    }
    run_guard(guard)?;
    Ok(event)
}

fn kept_moving(journal_id: &str) -> OrreryError {
    let message = format!("memory journal {journal_id} kept moving under this append; try again");
    OrreryError::new(ErrorCode::RetryConflict, message).with_details(json!({ "journalId": journal_id }))
}

/// Validation and retry are shared; storing an event at exactly its `seq` is the log's. Clones are the
/// same journal.
pub struct BaseMemoryJournal<L>(Rc<Journal<L>>);

impl<L> Clone for BaseMemoryJournal<L> {
    fn clone(&self) -> Self {
        BaseMemoryJournal(self.0.clone())
    }
}

pub type InMemoryMemoryJournal = BaseMemoryJournal<EventsInMemory<MemoryEvent>>;

impl InMemoryMemoryJournal {
    pub fn new(clock: Rc<dyn Clock>) -> Self {
        BaseMemoryJournal(Rc::new(Journal {
            log: EventsInMemory::default(),
            usage: Rc::new(InMemoryMemoryUsage::default()),
            clock,
            turns: Queues::default(),
        }))
    }
}

/// `<dir>/memory/<journalId>.jsonl`, one JSON event per line.
pub type JsonlMemoryJournal = BaseMemoryJournal<EventFiles<MemoryEvent>>;

impl JsonlMemoryJournal {
    pub fn new(dir: &str, clock: Rc<dyn Clock>, logger: Option<Rc<dyn Logger>>) -> Self {
        let not_an_event = |journal_id: &str| {
            invalid(
                format!("memory journal {journal_id} holds a line that is not an event"),
                json!({ "journalId": journal_id }),
            )
        };
        let dir = node_path::join(&[dir, MEMORY_JOURNAL_DIR]);
        BaseMemoryJournal(Rc::new(Journal {
            usage: Rc::new(FileMemoryUsage::new(node_path::join(&[&dir, MEMORY_USAGE_DIR]))),
            log: EventFiles::new(dir, logger, parse, not_an_event),
            clock,
            turns: Queues::default(),
        }))
    }
}

impl<L: EventLog<MemoryEvent>> BaseMemoryJournal<L> {
    /// Every event of `journal_id`, read under the journal's lock and strictly (a line that is not
    /// valid UTF-8 or JSON, or out of sequence, fails rather than being skipped), so no append lands
    /// halfway through it: the consistent copy a backup takes.
    pub async fn snapshot(&self, journal_id: &str) -> Result<Vec<MemoryEvent>> {
        check_journal_id(journal_id)?;
        let mut events = Vec::new();
        self.0
            .log
            .rewrite(journal_id, |current| {
                events = current;
                Ok(None)
            })
            .await?;
        reduce_memory(&events, &MemoryState::default())?; // fails for a journal that does not replay
        Ok(events)
    }
}

#[async_trait(?Send)]
impl<L: EventLog<MemoryEvent> + 'static> MemoryJournal for BaseMemoryJournal<L> {
    async fn append(
        &self,
        journal_id: &str,
        input: MemoryEventInput,
        options: MemoryAppendOptions,
    ) -> Result<MemoryEvent> {
        check_journal_id(journal_id)?;
        refuse_purge_only(journal_id, &input.payload)?;
        let (journal, journal_id) = (self.0.clone(), journal_id.to_owned());
        finish(async move {
            let write = journal.append(&journal_id, input, options);
            journal.turns.run(&journal_id, write).await
        })
        .await
    }

    async fn append_consolidation(
        &self,
        journal_id: &str,
        input: MemoryEventInput,
        options: MemoryAppendOptions,
    ) -> Result<UniqueAppend<MemoryEvent>> {
        check_journal_id(journal_id)?;
        let (journal, journal_id) = (self.0.clone(), journal_id.to_owned());
        finish(async move {
            let write = journal.append_consolidation(&journal_id, input, options);
            journal.turns.run(&journal_id, write).await
        })
        .await
    }

    async fn read(&self, journal_id: &str) -> Result<Vec<MemoryEvent>> {
        check_journal_id(journal_id)?;
        self.0.log.read(journal_id).await
    }

    async fn state(&self, journal_id: &str) -> Result<MemoryState> {
        check_journal_id(journal_id)?;
        self.0.state(journal_id).await
    }

    async fn list(&self) -> Result<Vec<String>> {
        self.0.log.keys().await
    }

    async fn purge(&self, journal_id: &str, entry_id: &str) -> Result<usize> {
        check_journal_id(journal_id)?;
        let (journal, journal_id, entry_id) = (self.0.clone(), journal_id.to_owned(), entry_id.to_owned());
        finish(async move { journal.purge(&journal_id, &entry_id).await }).await
    }

    fn usage(&self) -> Rc<dyn MemoryUsageLog> {
        self.0.usage.clone()
    }
}
