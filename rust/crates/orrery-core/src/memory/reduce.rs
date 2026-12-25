//! Folding the memory journal into the current entries (ADR 0012).
//!
//! `apply_memory_event` never changes the state it is given, so a reader may keep a state, fold
//! further events onto it later, and get exactly what a replay of the whole journal gives. An
//! event that does not apply to the state it follows fails with `MEMORY_INVALID`; the store checks
//! an event this way before appending it, so a journal on disk replays cleanly.
//!
//! A purged journal (#1394) replays to the same state as before its purge. Between a forgotten
//! entry's redacted add and its forget, the entry is held as a placeholder: the content-free
//! shape the events about it are checked against. A placeholder is never one of the entries a
//! reader gets, and the forget removes it.
//!
//! The state's maps and entries are shared between copies, so keeping one costs little.

use std::collections::HashSet;
use std::sync::Arc;

use indexmap::IndexMap;
use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_js::string::compare;

use super::{
    MemoryAddedPayload, MemoryConsolidatedEntry, MemoryConsolidatedPayload, MemoryEntry, MemoryEvent,
    MemoryEventMemoryRedacted, MemoryHeldPayload, MemoryLevel, MemoryLevelMovedPayload, MemoryOrigin, MemoryOriginKind,
    MemoryOwner, MemoryRedactedPayload, MemoryStatus, MemorySupersededPayload, MemoryTrust, RedactedMemoryEntry,
    more_or_equally_private,
};

/// What remains of a forgotten entry: its id, when, and who. Never its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryTombstone {
    pub id: String,
    pub at: String,
    pub origin: MemoryOrigin,
}

/// A proposal a `memory.admitting` gate held for a person (#1941, `memory.held`): when, by which
/// gate, and whether it failed, by fixed code. Never what a gate wrote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryHold {
    pub at: String,
    /// A hook's id, a plugin gate's id, or `hooks` when they could not be asked.
    pub gate: String,
    pub failed: bool,
    /// The failure's fixed code, when it failed.
    pub failure: Option<String>,
}

/// A forgotten entry between its redacted add and its forget, while a purged journal replays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryPlaceholder {
    pub entry: RedactedMemoryEntry,
    pub copies: Vec<String>,
    pub superseded_by: Option<String>,
}

type Shared<T> = Arc<IndexMap<String, T>>;

/// The folded journal. `Default` is the empty state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryState {
    /// The `seq` the next event must carry.
    pub next_seq: i64,
    pub entries: Shared<Arc<MemoryEntry>>,
    pub forgotten: Shared<Arc<MemoryTombstone>>,
    /// Placeholders of purged entries not yet forgotten in the replay; empty once a journal is whole.
    pub placeholders: Shared<Arc<MemoryPlaceholder>>,
    /// The keys of the consolidations this journal took (#1402), each with when: each is taken once.
    pub consolidated: Shared<String>,
    /// The proposals a `memory.admitting` gate held (#1941), by entry: only a person admits one. A
    /// hold ends when the note is admitted or forgotten.
    pub held: Shared<Arc<MemoryHold>>,
}

/// Only a person or a policy that names itself may put an entry in the pinned core.
fn may_pin(origin: &MemoryOrigin) -> bool {
    match origin.kind {
        MemoryOriginKind::Person => true,
        MemoryOriginKind::Policy => origin.policy.as_ref().is_some_and(|policy| !policy.is_empty()),
        MemoryOriginKind::Agent | MemoryOriginKind::System => false,
    }
}

/// Fold `events` onto `state` (`MemoryState::default()` to replay a whole journal).
pub fn reduce_memory<'a>(
    events: impl IntoIterator<Item = &'a MemoryEvent>,
    state: &MemoryState,
) -> Result<MemoryState> {
    events.into_iter().try_fold(state.clone(), apply)
}

/// The state after `event`. `state` itself never changes.
pub fn apply_memory_event(state: &MemoryState, event: &MemoryEvent) -> Result<MemoryState> {
    apply(state.clone(), event)
}

/// The current entries, oldest first (by `created_at`, then id).
pub fn memory_entries(state: &MemoryState) -> Vec<Arc<MemoryEntry>> {
    let mut entries: Vec<_> = state.entries.values().cloned().collect();
    entries.sort_by(|a, b| compare(&a.created_at, &b.created_at).then_with(|| compare(&a.id, &b.id)));
    entries
}

/// What every event about an entry checks, which an entry and a placeholder both have.
struct Held {
    id: String,
    status: MemoryStatus,
    level: MemoryLevel,
    supersedes: Vec<String>,
    copies: Vec<String>,
    replaces: Option<String>,
    /// A placeholder has none.
    trust: Option<MemoryTrust>,
}

/// What an event changes about an entry. What is `None` stays.
#[derive(Default)]
struct Changes {
    status: Option<MemoryStatus>,
    level: Option<MemoryLevel>,
    superseded_by: Option<String>,
    supersedes: Option<Vec<String>>,
    copies: Option<Vec<String>>,
    trust: Option<MemoryTrust>,
    confirmed: bool,
    replaced: bool,
}

/// One event on its way into the state it changes in place.
struct Fold<'a> {
    state: MemoryState,
    event: &'a MemoryEvent,
}

fn apply(state: MemoryState, event: &MemoryEvent) -> Result<MemoryState> {
    let mut fold = Fold { state, event };
    fold.apply()?;
    fold.state.next_seq += 1;
    Ok(fold.state)
}

fn proposed_or_active(status: MemoryStatus) -> bool {
    matches!(status, MemoryStatus::Proposed | MemoryStatus::Active)
}

fn active_or_stale(status: MemoryStatus) -> bool {
    matches!(status, MemoryStatus::Active | MemoryStatus::Stale)
}

fn has_duplicate(ids: &[String]) -> bool {
    let mut seen = HashSet::new();
    !ids.iter().all(|id| seen.insert(id))
}

/// The parts of a new entry that need none of its content: what a purge keeps.
struct Added<'a> {
    id: &'a str,
    owner: &'a MemoryOwner,
    visibility: super::MemoryVisibility,
    level: MemoryLevel,
    status: MemoryStatus,
    supersedes: &'a [String],
    copy_of: Option<&'a str>,
    replaces: Option<&'a str>,
}

impl<'a> From<&'a RedactedMemoryEntry> for Added<'a> {
    fn from(entry: &'a RedactedMemoryEntry) -> Self {
        Added {
            id: &entry.id,
            owner: &entry.owner,
            visibility: entry.visibility,
            level: entry.level,
            status: entry.status,
            supersedes: &entry.supersedes,
            copy_of: entry.copy_of.as_deref(),
            replaces: entry.replaces.as_deref(),
        }
    }
}

impl<'a> From<&'a MemoryEntry> for Added<'a> {
    fn from(entry: &'a MemoryEntry) -> Self {
        Added {
            id: &entry.id,
            owner: &entry.owner,
            visibility: entry.visibility,
            level: entry.level,
            status: entry.status,
            supersedes: &entry.supersedes,
            copy_of: entry.copy_of.as_deref(),
            replaces: entry.replaces.as_deref(),
        }
    }
}

impl Fold<'_> {
    fn refuse(&self, message: impl std::fmt::Display, entry_id: Option<&str>) -> OrreryError {
        let (seq, r#type) = (self.event.seq(), self.event.r#type());
        let mut details = json!({ "seq": seq, "type": r#type });
        if let (Some(id), Some(details)) = (entry_id.filter(|id| !id.is_empty()), details.as_object_mut()) {
            details.insert("entryId".into(), id.into());
        }
        OrreryError::new(
            ErrorCode::MemoryInvalid,
            format!("memory journal #{seq} ({type}): {message}"),
        )
        .with_details(details)
    }

    fn existing(&self, id: &str) -> Result<Held> {
        if let Some(entry) = self.state.entries.get(id) {
            return Ok(Held {
                id: entry.id.clone(),
                status: entry.status,
                level: entry.level,
                supersedes: entry.supersedes.clone(),
                copies: entry.copies.clone(),
                replaces: entry.replaces.clone(),
                trust: Some(entry.trust),
            });
        }
        if let Some(held) = self.state.placeholders.get(id) {
            return Ok(Held {
                id: held.entry.id.clone(),
                status: held.entry.status,
                level: held.entry.level,
                supersedes: held.entry.supersedes.clone(),
                copies: held.copies.clone(),
                replaces: held.entry.replaces.clone(),
                trust: None,
            });
        }
        let message = if self.state.forgotten.contains_key(id) {
            format!("entry {id} was forgotten")
        } else {
            format!("no entry {id}")
        };
        Err(self.refuse(message, Some(id)))
    }

    fn live(&self, id: &str) -> Result<Held> {
        let entry = self.existing(id)?;
        if entry.status == MemoryStatus::Superseded {
            return Err(self.refuse(format!("entry {id} is superseded"), Some(id)));
        }
        Ok(entry)
    }

    fn put(&mut self, id: &str, changes: Changes) {
        if self.state.placeholders.contains_key(id) {
            let Some(held) = Arc::make_mut(&mut self.state.placeholders).get_mut(id) else {
                return;
            };
            let held = Arc::make_mut(held);
            held.entry.status = changes.status.unwrap_or(held.entry.status);
            held.entry.level = changes.level.unwrap_or(held.entry.level);
            held.superseded_by = changes.superseded_by.or(held.superseded_by.take());
            if let Some(supersedes) = changes.supersedes {
                held.entry.supersedes = supersedes;
            }
            held.copies = changes.copies.unwrap_or(std::mem::take(&mut held.copies));
            return;
        }
        let at = self.event.at();
        let Some(entry) = Arc::make_mut(&mut self.state.entries).get_mut(id) else {
            return;
        };
        let entry = Arc::make_mut(entry);
        entry.status = changes.status.unwrap_or(entry.status);
        entry.level = changes.level.unwrap_or(entry.level);
        entry.trust = changes.trust.unwrap_or(entry.trust);
        entry.superseded_by = changes.superseded_by.or(entry.superseded_by.take());
        if let Some(supersedes) = changes.supersedes {
            entry.supersedes = supersedes;
        }
        if let Some(copies) = changes.copies {
            entry.copies = copies;
        }
        if changes.confirmed {
            entry.last_confirmed = Some(at.to_owned());
        }
        if changes.replaced {
            entry.replaces = None;
        }
        entry.updated_at = at.to_owned();
    }

    fn unhold(&mut self, id: &str) {
        if self.state.held.contains_key(id) {
            Arc::make_mut(&mut self.state.held).shift_remove(id);
        }
    }

    fn check_pin(&self, level: MemoryLevel, id: &str) -> Result<()> {
        if level == MemoryLevel::L3 && !may_pin(self.event.origin()) {
            let message = "only a person or a named policy may move an entry to L3 (the pinned core)";
            return Err(self.refuse(message, Some(id)));
        }
        Ok(())
    }

    /// An add, whole or redacted: every check that does not need the entry's content. A whole
    /// entry has two more fields only the journal may write: `written` says whether it has one.
    fn add(&mut self, entry: &Added<'_>, written: bool, owner_approved_by: Option<&str>) -> Result<()> {
        let id = entry.id;
        let refuse = |fold: &Self, message: &str| Err(fold.refuse(message, Some(id)));
        if self.state.entries.contains_key(id)
            || self.state.placeholders.contains_key(id)
            || self.state.forgotten.contains_key(id)
        {
            return refuse(self, &format!("entry {id} already exists or was forgotten"));
        }
        if !proposed_or_active(entry.status) {
            return refuse(self, "a new entry is proposed or active");
        }
        if written {
            return refuse(self, "supersededBy and copies are kept by the journal, not written");
        }
        self.check_pin(entry.level, id)?;
        if has_duplicate(entry.supersedes) {
            return refuse(self, "supersedes lists an entry twice");
        }
        for target in entry.supersedes {
            if target == id {
                return refuse(self, "an entry cannot supersede itself");
            }
            self.live(target)?;
            self.put(
                target,
                Changes {
                    status: Some(MemoryStatus::Superseded),
                    superseded_by: Some(id.to_owned()),
                    ..Changes::default()
                },
            );
        }
        if let Some(replaces) = entry.replaces {
            if entry.status != MemoryStatus::Proposed {
                return refuse(self, "only a proposal names an entry it would replace");
            }
            if replaces == id {
                return refuse(self, "an entry cannot replace itself");
            }
            self.live(replaces)?;
        }
        let Some(copy_of) = entry.copy_of else {
            return Ok(());
        };
        let original = self.existing(copy_of)?;
        let (owner, visibility) = match (self.state.entries.get(copy_of), self.state.placeholders.get(copy_of)) {
            (Some(entry), _) => (entry.owner.clone(), entry.visibility),
            (None, Some(held)) => (held.entry.owner.clone(), held.entry.visibility),
            (None, None) => return Err(self.refuse(format!("no entry {copy_of}"), Some(copy_of))),
        };
        if !more_or_equally_private(entry.visibility, visibility) {
            return refuse(
                self,
                &format!("a copy cannot be less private than its original {}", original.id),
            );
        }
        if let MemoryOwner::User(user) = &owner {
            let principal = &user.principal;
            match entry.owner {
                MemoryOwner::User(copy) if copy.principal != *principal => {
                    return refuse(self, "a user's entry cannot be copied to another user");
                }
                MemoryOwner::Shared if owner_approved_by != Some(principal) => {
                    return refuse(
                        self,
                        &format!("making {principal}'s entry shared needs {principal}'s OK"),
                    );
                }
                MemoryOwner::User(_) | MemoryOwner::Shared => {}
            }
        }
        let mut copies = original.copies;
        copies.push(id.to_owned());
        self.put(
            copy_of,
            Changes {
                copies: Some(copies),
                ..Changes::default()
            },
        );
        Ok(())
    }

    fn add_whole(&mut self, entry: &MemoryEntry, owner_approved_by: Option<&str>) -> Result<()> {
        let written = entry.superseded_by.is_some() || !entry.copies.is_empty();
        self.add(&entry.into(), written, owner_approved_by)?;
        Arc::make_mut(&mut self.state.entries).insert(entry.id.clone(), Arc::new(entry.clone()));
        Ok(())
    }

    fn add_redacted(&mut self, entry: &RedactedMemoryEntry, owner_approved_by: Option<&str>) -> Result<()> {
        self.add(&entry.into(), false, owner_approved_by)?;
        let held = MemoryPlaceholder {
            entry: entry.clone(),
            copies: Vec::new(),
            superseded_by: None,
        };
        Arc::make_mut(&mut self.state.placeholders).insert(entry.id.clone(), Arc::new(held));
        Ok(())
    }

    fn mark_stale(&mut self, entry_id: &str) -> Result<()> {
        let entry = self.existing(entry_id)?;
        if entry.status != MemoryStatus::Active {
            return Err(self.refuse(format!("entry is {}, not active", entry.status), Some(&entry.id)));
        }
        self.put(
            entry_id,
            Changes {
                status: Some(MemoryStatus::Stale),
                ..Changes::default()
            },
        );
        Ok(())
    }

    fn move_level(&mut self, entry_id: &str, from: MemoryLevel, to: MemoryLevel) -> Result<()> {
        let entry = self.live(entry_id)?;
        if entry.level != from {
            return Err(self.refuse(format!("entry is at {}, not {from}", entry.level), Some(entry_id)));
        }
        if from == to {
            return Err(self.refuse("a level move changes the level", Some(entry_id)));
        }
        self.check_pin(to, entry_id)?;
        self.put(
            entry_id,
            Changes {
                level: Some(to),
                ..Changes::default()
            },
        );
        Ok(())
    }

    /// One consolidation's write: proposals only, confirmations of active entries only, under a key
    /// the journal has not taken. A redacted batch holds each forgotten entry as a placeholder.
    fn consolidate<'e>(
        &mut self,
        key: &str,
        batch: impl IntoIterator<Item = Batched<'e>>,
        confirmed: &[String],
    ) -> Result<()> {
        if self.state.consolidated.contains_key(key) {
            return Err(self.refuse(format!("consolidation {key} was already taken"), None));
        }
        for entry in batch {
            let (id, status) = match entry {
                Batched::Whole(entry) => (&entry.id, entry.status),
                Batched::Redacted(entry) => (&entry.id, entry.status),
            };
            if status != MemoryStatus::Proposed {
                return Err(self.refuse("a consolidation only proposes entries", Some(id)));
            }
            match entry {
                Batched::Whole(entry) => self.add_whole(entry, None)?,
                Batched::Redacted(entry) => self.add_redacted(entry, None)?,
            }
        }
        if has_duplicate(confirmed) {
            return Err(self.refuse("a consolidation confirms an entry once", None));
        }
        for entry_id in confirmed {
            let entry = self.existing(entry_id)?;
            if entry.status != MemoryStatus::Active {
                let message = format!("entry is {}; a consolidation confirms active entries", entry.status);
                return Err(self.refuse(message, Some(entry_id)));
            }
            self.put(
                entry_id,
                Changes {
                    confirmed: true,
                    ..Changes::default()
                },
            );
        }
        let at = self.event.at().to_owned();
        Arc::make_mut(&mut self.state.consolidated).insert(key.to_owned(), at);
        Ok(())
    }

    /// Admitted: by a person (who then vouches for it: `confirmed`, whatever the proposer called
    /// it, since a proposal is never a person's own statement), or by a named policy (#1403). A
    /// proposal that names a note it would replace replaces it now, and not before.
    fn activate(&mut self, entry_id: &str) -> Result<()> {
        let entry = self.existing(entry_id)?;
        if entry.status != MemoryStatus::Proposed {
            return Err(self.refuse(format!("entry is {}, not proposed", entry.status), Some(entry_id)));
        }
        // A held proposal (#1941) is a person's to admit, whoever else asks.
        let by_person = self.event.origin().kind == MemoryOriginKind::Person;
        if let Some(hold) = self.state.held.get(entry_id)
            && !by_person
        {
            let message = format!(
                "entry is held by memory.admitting gate {}; only a person admits it",
                hold.gate
            );
            return Err(self.refuse(message, Some(entry_id)));
        }
        self.unhold(entry_id);
        let mut changes = Changes {
            status: Some(MemoryStatus::Active),
            trust: by_person.then_some(MemoryTrust::Confirmed),
            ..Changes::default()
        };
        if let Some(replaced) = entry.replaces {
            let target = self.live(&replaced)?;
            if !active_or_stale(target.status) {
                let message = format!(
                    "entry {replaced} is {}; only an active or stale entry is replaced",
                    target.status
                );
                return Err(self.refuse(message, Some(entry_id)));
            }
            self.put(
                &replaced,
                Changes {
                    status: Some(MemoryStatus::Superseded),
                    superseded_by: Some(entry_id.to_owned()),
                    ..Changes::default()
                },
            );
            let mut supersedes = entry.supersedes;
            supersedes.push(replaced);
            changes.supersedes = Some(supersedes);
            changes.replaced = true;
        }
        self.put(entry_id, changes);
        Ok(())
    }

    fn confirm(&mut self, entry_id: &str) -> Result<()> {
        let entry = self.existing(entry_id)?;
        if !active_or_stale(entry.status) {
            let message = format!(
                "entry is {}; only an active or stale entry is confirmed",
                entry.status
            );
            return Err(self.refuse(message, Some(entry_id)));
        }
        let vouched =
            self.event.origin().kind == MemoryOriginKind::Person && entry.trust == Some(MemoryTrust::Inferred);
        self.put(
            entry_id,
            Changes {
                status: Some(MemoryStatus::Active),
                confirmed: true,
                trust: vouched.then_some(MemoryTrust::Confirmed),
                ..Changes::default()
            },
        );
        Ok(())
    }

    fn supersede(&mut self, MemorySupersededPayload { entry_id, by }: &MemorySupersededPayload) -> Result<()> {
        if entry_id == by {
            return Err(self.refuse("an entry cannot supersede itself", Some(entry_id)));
        }
        self.live(entry_id)?;
        let mut supersedes = self.live(by)?.supersedes;
        self.put(
            entry_id,
            Changes {
                status: Some(MemoryStatus::Superseded),
                superseded_by: Some(by.clone()),
                ..Changes::default()
            },
        );
        supersedes.push(entry_id.clone());
        self.put(
            by,
            Changes {
                supersedes: Some(supersedes),
                ..Changes::default()
            },
        );
        Ok(())
    }

    fn hold(&mut self, payload: &MemoryHeldPayload) -> Result<()> {
        let entry_id = &payload.entry_id;
        let entry = self.live(entry_id)?;
        if entry.status != MemoryStatus::Proposed {
            let message = format!("entry is {}, not proposed; only a proposal is held", entry.status);
            return Err(self.refuse(message, Some(entry_id)));
        }
        if let Some(held) = self.state.held.get(entry_id) {
            let message = format!("entry is already held by memory.admitting gate {}", held.gate);
            return Err(self.refuse(message, Some(entry_id)));
        }
        let hold = MemoryHold {
            at: self.event.at().to_owned(),
            gate: payload.gate.clone(),
            failed: payload.failed,
            failure: payload.failure.clone(),
        };
        Arc::make_mut(&mut self.state.held).insert(entry_id.clone(), Arc::new(hold));
        Ok(())
    }

    fn forget(&mut self, entry_id: &str) -> Result<()> {
        self.existing(entry_id)?;
        self.unhold(entry_id);
        if self.state.entries.contains_key(entry_id) {
            Arc::make_mut(&mut self.state.entries).shift_remove(entry_id);
        }
        if self.state.placeholders.contains_key(entry_id) {
            Arc::make_mut(&mut self.state.placeholders).shift_remove(entry_id);
        }
        let tombstone = MemoryTombstone {
            id: entry_id.to_owned(),
            at: self.event.at().to_owned(),
            origin: self.event.origin().clone(),
        };
        Arc::make_mut(&mut self.state.forgotten).insert(entry_id.to_owned(), Arc::new(tombstone));
        Ok(())
    }

    fn apply(&mut self) -> Result<()> {
        if self.event.seq() != self.state.next_seq {
            let message = format!("expected sequence number {}", self.state.next_seq);
            return Err(self.refuse(message, None));
        }
        match self.event {
            MemoryEvent::MemoryConsolidated(event) => {
                let MemoryConsolidatedPayload {
                    key,
                    entries,
                    confirmed,
                } = &event.payload;
                self.consolidate(key, entries.iter().map(Batched::Whole), confirmed)
            }
            MemoryEvent::MemoryAdded(event) => {
                let MemoryAddedPayload {
                    entry,
                    owner_approved_by,
                } = &event.payload;
                self.add_whole(entry, owner_approved_by.as_deref())
            }
            MemoryEvent::MemoryActivated(event) => self.activate(&event.payload.entry_id),
            MemoryEvent::MemoryConfirmed(event) => self.confirm(&event.payload.entry_id),
            MemoryEvent::MemoryMarkedStale(event) => self.mark_stale(&event.payload.entry_id),
            MemoryEvent::MemorySuperseded(event) => self.supersede(&event.payload),
            MemoryEvent::MemoryLevelMoved(event) => {
                let MemoryLevelMovedPayload { entry_id, from, to, .. } = &event.payload;
                self.move_level(entry_id, *from, *to)
            }
            MemoryEvent::MemoryHeld(event) => self.hold(&event.payload),
            MemoryEvent::MemoryForgotten(event) => self.forget(&event.payload.entry_id),
            MemoryEvent::MemoryRedacted(event) => match &event.payload {
                MemoryRedactedPayload::MemoryConsolidated {
                    key,
                    entries,
                    confirmed,
                    ..
                } => self.consolidate(key, entries.iter().map(Batched::from), confirmed),
                MemoryRedactedPayload::MemoryAdded {
                    entry,
                    owner_approved_by,
                    ..
                } => self.add_redacted(entry, owner_approved_by.as_deref()),
                MemoryRedactedPayload::MemoryMarkedStale { entry_id, .. } => self.mark_stale(entry_id),
                MemoryRedactedPayload::MemoryLevelMoved { entry_id, from, to, .. } => {
                    self.move_level(entry_id, *from, *to)
                }
            },
        }
    }
}

/// One entry of a consolidation: whole, or without what it said (it was purged).
enum Batched<'a> {
    Whole(&'a MemoryEntry),
    Redacted(&'a RedactedMemoryEntry),
}

impl<'a> From<&'a MemoryConsolidatedEntry> for Batched<'a> {
    fn from(entry: &'a MemoryConsolidatedEntry) -> Self {
        match entry {
            MemoryConsolidatedEntry::Whole(entry) => Batched::Whole(entry),
            MemoryConsolidatedEntry::Redacted(entry) => Batched::Redacted(entry),
        }
    }
}

/// What a purge keeps of `entry`: never what it said.
fn redacted_entry(entry: &MemoryEntry) -> RedactedMemoryEntry {
    let some = |id: &Option<String>| id.clone().filter(|id| !id.is_empty());
    RedactedMemoryEntry {
        id: entry.id.clone(),
        owner: entry.owner.clone(),
        visibility: entry.visibility,
        level: entry.level,
        status: entry.status,
        supersedes: entry.supersedes.clone(),
        copy_of: some(&entry.copy_of),
        replaces: some(&entry.replaces),
    }
}

/// The purged form of `event` for the forgotten entry `entry_id` (#1394), or `None` when the
/// event says nothing of that entry's content: its add (text, why, topic, kind, place, sources)
/// and the reasons of its stale marks and level moves. Ids, times, levels and the actor stay, so
/// the purged journal replays to the same state. An event already redacted is left as it is.
pub fn redact_memory_event(event: &MemoryEvent, entry_id: &str, purged_at: &str) -> Option<MemoryEvent> {
    let purged_at = purged_at.to_owned();
    let payload = match event {
        MemoryEvent::MemoryAdded(event) if event.payload.entry.id == entry_id => MemoryRedactedPayload::MemoryAdded {
            entry: redacted_entry(&event.payload.entry),
            owner_approved_by: event.payload.owner_approved_by.clone().filter(|by| !by.is_empty()),
            purged_at,
        },
        MemoryEvent::MemoryConsolidated(event) if event.payload.entries.iter().any(|entry| entry.id == entry_id) => {
            let MemoryConsolidatedPayload {
                key,
                entries,
                confirmed,
            } = &event.payload;
            MemoryRedactedPayload::MemoryConsolidated {
                key: key.clone(),
                entries: entries.iter().map(|entry| without(entry, entry_id)).collect(),
                confirmed: confirmed.clone(),
                purged_at,
            }
        }
        // A batch may hold several entries forgotten one after another: each purge empties its own.
        MemoryEvent::MemoryRedacted(event) => match &event.payload {
            MemoryRedactedPayload::MemoryConsolidated {
                key,
                entries,
                confirmed,
                purged_at,
            } if entries
                .iter()
                .any(|entry| matches!(entry, MemoryConsolidatedEntry::Whole(entry) if entry.id == entry_id)) =>
            {
                MemoryRedactedPayload::MemoryConsolidated {
                    key: key.clone(),
                    entries: entries
                        .iter()
                        .map(|entry| match entry {
                            MemoryConsolidatedEntry::Whole(entry) => without(entry, entry_id),
                            MemoryConsolidatedEntry::Redacted(_) => entry.clone(),
                        })
                        .collect(),
                    confirmed: confirmed.clone(),
                    purged_at: purged_at.clone(),
                }
            }
            _ => return None,
        },
        MemoryEvent::MemoryMarkedStale(event) if event.payload.entry_id == entry_id => {
            MemoryRedactedPayload::MemoryMarkedStale {
                entry_id: entry_id.to_owned(),
                purged_at,
            }
        }
        MemoryEvent::MemoryLevelMoved(event) if event.payload.entry_id == entry_id => {
            MemoryRedactedPayload::MemoryLevelMoved {
                entry_id: entry_id.to_owned(),
                from: event.payload.from,
                to: event.payload.to,
                purged_at,
            }
        }
        _ => return None,
    };
    Some(MemoryEvent::MemoryRedacted(MemoryEventMemoryRedacted {
        id: event.id().to_owned(),
        seq: event.seq(),
        at: event.at().to_owned(),
        origin: event.origin().clone(),
        payload,
    }))
}

fn without(entry: &MemoryEntry, entry_id: &str) -> MemoryConsolidatedEntry {
    if entry.id == entry_id {
        MemoryConsolidatedEntry::Redacted(redacted_entry(entry))
    } else {
        MemoryConsolidatedEntry::Whole(entry.clone())
    }
}
