//! The moves one note has made (#1407), read from the memory journal (ADR 0012).
//!
//! An entry says what it is now; the journal says how it came to be: written, admitted, held,
//! confirmed, marked stale, moved on the promotion ladder, replaced. `memory_moves` picks out one
//! note's, oldest first, each with when and by whom.
//!
//! Only what is about that note is returned. A consolidation is one event over many notes, so its
//! key and the other notes in it are left out; a linked copy is the copy's own beginning, and is
//! not listed as a move of the original. Another note is named only by id, and only when it
//! replaced this one or was replaced by it, which the entry itself already says.
//!
//! Who may ask is the caller's to decide (`MemoryService`): nothing here checks it.

use std::collections::HashMap;

use orrery_model::{
    MemoryEntry, MemoryEvent, MemoryEventMemoryRedacted,
    MemoryEventMemoryRedactedMemoryConsolidatedEntries as RedactedBatchEntry, MemoryEventPayload, MemoryLevel,
    MemoryOrigin, MemoryStatus, RedactedMemoryEntry,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryMove {
    pub at: String,
    pub origin: MemoryOrigin,
    pub kind: MemoryMoveKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemoryMoveKind {
    Written {
        status: MemoryStatus,
        level: MemoryLevel,
        /// The notes it replaced as it was written.
        replaced: Vec<String>,
    },
    /// A `memory.admitting` gate left it for a person (#1941): the gate's id and fixed code only.
    Held {
        gate: String,
        failed: bool,
        failure: Option<String>,
    },
    /// A proposal was admitted, replacing the note it named, if it named one.
    Activated {
        replaced: Vec<String>,
    },
    Confirmed,
    Stale {
        reason: String,
    },
    Level {
        from: MemoryLevel,
        to: MemoryLevel,
        reason: String,
    },
    Superseded {
        by: String,
    },
    /// It took the place of a note that was already there.
    Replaced {
        replaced: Vec<String>,
    },
}

/// What of an add a move needs, which a purge keeps.
struct Added<'a> {
    id: &'a str,
    status: MemoryStatus,
    level: MemoryLevel,
    supersedes: &'a [String],
    replaces: Option<&'a str>,
}

impl<'a> From<&'a MemoryEntry> for Added<'a> {
    fn from(entry: &'a MemoryEntry) -> Self {
        Added {
            id: &entry.id,
            status: entry.status,
            level: entry.level,
            supersedes: &entry.supersedes,
            replaces: entry.replaces.as_deref(),
        }
    }
}

impl<'a> From<&'a RedactedMemoryEntry> for Added<'a> {
    fn from(entry: &'a RedactedMemoryEntry) -> Self {
        Added {
            id: &entry.id,
            status: entry.status,
            level: entry.level,
            supersedes: &entry.supersedes,
            replaces: entry.replaces.as_deref(),
        }
    }
}

impl<'a> From<&'a RedactedBatchEntry> for Added<'a> {
    fn from(entry: &'a RedactedBatchEntry) -> Self {
        match entry {
            RedactedBatchEntry::MemoryEntry(entry) => entry.into(),
            RedactedBatchEntry::RedactedMemoryEntry(entry) => entry.into(),
        }
    }
}

struct Moves<'a> {
    entry_id: &'a str,
    /// The note each proposal would replace once it is admitted.
    replaces: HashMap<&'a str, &'a str>,
    moves: Vec<MemoryMove>,
}

impl<'a> Moves<'a> {
    fn push(&mut self, event: &MemoryEvent, kind: MemoryMoveKind) {
        self.moves.push(MemoryMove {
            at: event.at.clone(),
            origin: event.origin.clone(),
            kind,
        });
    }

    fn superseded(&mut self, event: &MemoryEvent, by: &str) {
        self.push(event, MemoryMoveKind::Superseded { by: by.to_owned() });
    }

    fn added(&mut self, event: &MemoryEvent, entry: Added<'a>) {
        if let Some(replaces) = entry.replaces {
            self.replaces.insert(entry.id, replaces);
        }
        if entry.id == self.entry_id {
            self.push(
                event,
                MemoryMoveKind::Written {
                    status: entry.status,
                    level: entry.level,
                    replaced: entry.supersedes.to_vec(),
                },
            );
        } else if entry.supersedes.iter().any(|id| id == self.entry_id) {
            self.superseded(event, entry.id);
        }
    }

    fn batch(&mut self, event: &MemoryEvent, entries: impl IntoIterator<Item = Added<'a>>, confirmed: &[String]) {
        for entry in entries {
            self.added(event, entry);
        }
        if confirmed.iter().any(|id| id == self.entry_id) {
            self.push(event, MemoryMoveKind::Confirmed);
        }
    }

    fn event(&mut self, event: &'a MemoryEvent) {
        let entry_id = self.entry_id;
        match &event.payload {
            MemoryEventPayload::MemoryAdded(added) => self.added(event, (&added.entry).into()),
            MemoryEventPayload::MemoryConsolidated(batch) => {
                self.batch(event, batch.entries.iter().map(Added::from), &batch.confirmed);
            }
            MemoryEventPayload::MemoryActivated(activated) => {
                let id = activated.entry_id.as_str();
                let target = self.replaces.get(id).copied();
                if id == entry_id {
                    let replaced = target.map(str::to_owned).into_iter().collect();
                    self.push(event, MemoryMoveKind::Activated { replaced });
                } else if target == Some(entry_id) {
                    self.superseded(event, id);
                }
            }
            MemoryEventPayload::MemoryConfirmed(confirmed) => {
                if confirmed.entry_id == entry_id {
                    self.push(event, MemoryMoveKind::Confirmed);
                }
            }
            MemoryEventPayload::MemoryMarkedStale(marked) => {
                if marked.entry_id == entry_id {
                    let reason = marked.reason.clone();
                    self.push(event, MemoryMoveKind::Stale { reason });
                }
            }
            MemoryEventPayload::MemorySuperseded(superseded) => {
                if superseded.entry_id == entry_id {
                    self.superseded(event, &superseded.by);
                } else if superseded.by == entry_id {
                    let replaced = vec![superseded.entry_id.clone()];
                    self.push(event, MemoryMoveKind::Replaced { replaced });
                }
            }
            MemoryEventPayload::MemoryLevelMoved(moved) => {
                if moved.entry_id == entry_id {
                    let (from, to, reason) = (moved.from, moved.to, moved.reason.clone());
                    self.push(event, MemoryMoveKind::Level { from, to, reason });
                }
            }
            MemoryEventPayload::MemoryHeld(held) => {
                if held.entry_id == entry_id {
                    let (gate, failed, failure) = (held.gate.clone(), held.failed, held.failure.clone());
                    self.push(event, MemoryMoveKind::Held { gate, failed, failure });
                }
            }
            // A purge empties only what is about a forgotten note, but that note may have replaced this
            // one, and a purged consolidation still confirms and proposes the others.
            MemoryEventPayload::MemoryRedacted(redacted) => match redacted {
                MemoryEventMemoryRedacted::MemoryAdded(added) => self.added(event, (&added.entry).into()),
                MemoryEventMemoryRedacted::MemoryConsolidated(batch) => {
                    self.batch(event, batch.entries.iter().map(Added::from), &batch.confirmed);
                }
                MemoryEventMemoryRedacted::MemoryMarkedStale(_) | MemoryEventMemoryRedacted::MemoryLevelMoved(_) => {}
            },
            // `memory_moves` ends at the note's own.
            MemoryEventPayload::MemoryForgotten(_) => {}
        }
    }
}

/// Every move of `entry_id` in `events` (one whole journal, in order), oldest first. None when the
/// journal holds no such note, or says it was forgotten: a tombstone counts from the moment it is
/// there, whether or not the purge that empties the events before it has run. A note that is there has
/// at least one move.
pub fn memory_moves<'a>(events: impl IntoIterator<Item = &'a MemoryEvent>, entry_id: &'a str) -> Vec<MemoryMove> {
    let mut moves = Moves {
        entry_id,
        replaces: HashMap::new(),
        moves: Vec::new(),
    };
    for event in events {
        if matches!(&event.payload, MemoryEventPayload::MemoryForgotten(gone) if gone.entry_id == entry_id) {
            return Vec::new();
        }
        moves.event(event);
    }
    moves.moves
}
