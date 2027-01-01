//! The lifecycle bus (#1932, experimental flag `hooks`; docs/hooks.md): a memory journal record,
//! mapped to its `memory.changed` events.
//!
//! A fold, like a run's (`run_events.rs`): most records name an entry by id only, and the payload
//! carries the entry's owner and place kinds, which only the record that added the entry holds.
//! `MemoryLifecycleFold` keeps those two kinds per entry and nothing of what an entry says. Feed it
//! every record of one journal, in `seq` order, from 0.
//!
//! | Record | `change`, one event per entry it names |
//! | --- | --- |
//! | `memory.added` | `proposed` for a proposal, `added` for an entry added active |
//! | `memory.consolidated` | `proposed` per proposal, then `confirmed` per entry it confirmed |
//! | `memory.activated`, `memory.confirmed`, `memory.marked-stale`, `memory.superseded`, `memory.level-moved`, `memory.forgotten` | the type without its `memory.` prefix |
//! | `memory.held` | `held` (#1941: a `memory.admitting` gate held the proposal for a person) |
//! | `memory.redacted` | none: a purge rewrote an earlier record; it is no new change |
//!
//! A purge removes the place of a forgotten entry's add from the journal. Replaying a purged
//! journal therefore knows that entry's owner but not its place, and its records yield nothing:
//! the payload needs a place and none is invented. The live stream reported them before the purge.

use std::collections::HashMap;

use orrery_base::{OrreryError, Result, json};
use orrery_model::{
    HookEventName, MemoryEntry, MemoryEvent, MemoryEventMemoryRedacted,
    MemoryEventMemoryRedactedMemoryConsolidatedEntries, MemoryEventPayload, MemoryStatus,
};

use super::event::{LifecycleEvent, LifecycleEventIds, lifecycle_event, payload};

/// An entry's owner and place kinds.
#[derive(Debug, Clone, Copy)]
struct Scope {
    owner: &'static str,
    place: &'static str,
}

impl Scope {
    fn of(entry: &MemoryEntry) -> Self {
        Scope {
            owner: entry.owner.kind(),
            place: entry.place.kind(),
        }
    }
}

/// What a memory journal's earlier records tell its later ones.
#[derive(Debug, Clone)]
pub struct MemoryLifecycleFold {
    pub journal_id: String,
    /// The `seq` of the last record folded; -1 before the first.
    pub seq: i64,
    /// Each entry's owner and place kinds; absent for an entry whose place a purge removed.
    scopes: HashMap<String, Scope>,
}

impl MemoryLifecycleFold {
    pub fn new(journal_id: impl Into<String>) -> Self {
        MemoryLifecycleFold {
            journal_id: journal_id.into(),
            seq: -1,
            scopes: HashMap::new(),
        }
    }

    fn changed(&self, at: &str, entry_id: &str, change: &str) -> Option<LifecycleEvent> {
        let scope = self.scopes.get(entry_id)?;
        Some(lifecycle_event(
            HookEventName::MemoryChanged,
            at,
            LifecycleEventIds::none(),
            payload([
                ("noteId", Some(json!(entry_id))),
                ("change", Some(json!(change))),
                ("owner", Some(json!(scope.owner))),
                ("place", Some(json!(scope.place))),
            ]),
        ))
    }

    fn added(&mut self, at: &str, entry: &MemoryEntry) -> Option<LifecycleEvent> {
        self.scopes.insert(entry.id.clone(), Scope::of(entry));
        let proposed = entry.status == MemoryStatus::Proposed;
        self.changed(at, &entry.id, if proposed { "proposed" } else { "added" })
    }
}

/// The lifecycle events `event` yields, after folding it into `fold`. An error out of sequence.
pub fn map_memory_event(fold: &mut MemoryLifecycleFold, event: &MemoryEvent) -> Result<Vec<LifecycleEvent>> {
    if event.seq != fold.seq + 1 {
        return Err(OrreryError::plain(format!(
            "memory journal {}: record {} folded after record {}",
            fold.journal_id, event.seq, fold.seq
        )));
    }
    fold.seq = event.seq;
    let at = event.at.as_str();
    use MemoryEventPayload as P;
    let entry_id = match &event.payload {
        P::MemoryAdded(added) => return Ok(fold.added(at, &added.entry).into_iter().collect()),
        P::MemoryConsolidated(consolidated) => {
            let mut events = Vec::new();
            for entry in &consolidated.entries {
                events.extend(fold.added(at, entry));
            }
            for entry_id in &consolidated.confirmed {
                events.extend(fold.changed(at, entry_id, "confirmed"));
            }
            return Ok(events);
        }
        P::MemoryRedacted(redacted) => {
            forget_places(fold, redacted);
            return Ok(Vec::new());
        }
        P::MemoryActivated(change) => &change.entry_id,
        P::MemoryConfirmed(change) => &change.entry_id,
        P::MemoryMarkedStale(change) => &change.entry_id,
        P::MemorySuperseded(change) => &change.entry_id,
        P::MemoryLevelMoved(change) => &change.entry_id,
        P::MemoryForgotten(change) => &change.entry_id,
        P::MemoryHeld(change) => &change.entry_id,
    };
    let name = event.event_type().as_str();
    let change = name.strip_prefix("memory.").unwrap_or(name);
    Ok(fold.changed(at, entry_id, change).into_iter().collect())
}

fn forget_places(fold: &mut MemoryLifecycleFold, redacted: &MemoryEventMemoryRedacted) {
    use MemoryEventMemoryRedactedMemoryConsolidatedEntries as Entry;
    match redacted {
        MemoryEventMemoryRedacted::MemoryAdded(added) => {
            fold.scopes.remove(&added.entry.id);
        }
        MemoryEventMemoryRedacted::MemoryConsolidated(consolidated) => {
            for entry in &consolidated.entries {
                match entry {
                    Entry::MemoryEntry(entry) => {
                        fold.scopes.insert(entry.id.clone(), Scope::of(entry));
                    }
                    Entry::RedactedMemoryEntry(entry) => {
                        fold.scopes.remove(&entry.id);
                    }
                }
            }
        }
        MemoryEventMemoryRedacted::MemoryMarkedStale(_) | MemoryEventMemoryRedacted::MemoryLevelMoved(_) => {}
    }
}
