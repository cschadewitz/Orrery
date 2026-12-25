//! The memory journal (#1394, experimental flag `project-memory`; ADR 0012): the append-only log of
//! every change to project memory, one log per journal id (a workspace identity, or later the
//! daemon owner's user-memory home).

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Json, Result};
use orrery_core::memory::MemoryState;
use orrery_model::{MemoryEvent, MemoryEventInput};

use crate::memory_usage::MemoryUsageLog;

/// The directory under a store root that holds memory journals.
pub const MEMORY_JOURNAL_DIR: &str = "memory";
/// Under it, the read counters (#1404), one file per journal (memory_usage.rs).
pub const MEMORY_USAGE_DIR: &str = "usage";

/// A last check, called under a journal's write lock with the event built and nothing written yet:
/// the last point a write can still be refused. An error refuses it, and then nothing is written.
pub type WriteGuard = Rc<dyn Fn() -> Result<()>>;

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
