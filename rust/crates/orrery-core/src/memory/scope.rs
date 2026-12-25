//! The scope filter (ADR 0012): which entries a session may be told, and how entries on one topic
//! rank against each other. This is the guarantee that a user's entries never reach another
//! user's runs and that a project's or repo's entries never reach a session elsewhere; the brief
//! composer (#1396) reads memory through it and nothing else.

use std::cmp::Ordering;
use std::collections::HashMap;

use orrery_js::string::compare;
use orrery_model::{MemoryEntry, MemoryOwner, MemoryStatus};

use super::entry::place_rank;
use super::{MemorySessionPlace, place_contains};

/// Who is reading memory, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryReader {
    /// The principal the run works for (#1395). `None` for a run that works for nobody (a
    /// triggered run): it reads shared entries only.
    pub person: Option<String>,
    pub place: MemorySessionPlace,
}

/// Whether `entry` may reach `reader`: its owner is shared or the reader's person, and its place
/// contains the reader's place. Status is not considered here; `select_memory` does that.
pub fn memory_in_scope(entry: &MemoryEntry, reader: &MemoryReader) -> bool {
    let owned = match &entry.owner {
        MemoryOwner::Shared(_) => true,
        MemoryOwner::User(user) => reader.person.as_ref() == Some(&user.principal),
    };
    owned && place_contains(&entry.place, &reader.place)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryConflictKind {
    /// The reader's own entries and shared ones on one topic. Both are kept; the shared ones come
    /// first and the personal ones never override them.
    PersonalVsShared,
    /// More than one entry of one owner at the same place on one topic.
    SamePrecedence,
}

impl MemoryConflictKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PersonalVsShared => "personal-vs-shared",
            Self::SamePrecedence => "same-precedence",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryConflict {
    pub topic: String,
    pub kind: MemoryConflictKind,
    pub entry_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverriddenMemory {
    pub entry: MemoryEntry,
    pub by: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScopedMemory {
    /// What the reader may be told: shared before personal, narrowest place first, then oldest.
    pub entries: Vec<MemoryEntry>,
    /// In scope but replaced by a narrower entry of the same owner on the same topic.
    pub overridden: Vec<OverriddenMemory>,
    pub conflicts: Vec<MemoryConflict>,
}

fn shared(entry: &MemoryEntry) -> bool {
    matches!(entry.owner, MemoryOwner::Shared(_))
}

fn order(a: &MemoryEntry, b: &MemoryEntry) -> Ordering {
    shared(b)
        .cmp(&shared(a))
        .then_with(|| place_rank(&a.place).cmp(&place_rank(&b.place)))
        .then_with(|| compare(&a.created_at, &b.created_at))
        .then_with(|| compare(&a.id, &b.id))
}

/// The entries `reader` may be told, from `entries` (the current entries, e.g. `memory_entries`).
/// Only entries in `statuses` (`active` by default) and in scope count. On one topic, within one
/// owner (shared, or the reader's own), the narrowest place wins (repo, then project, then
/// everywhere) and the wider entries are `overridden`. A personal entry never overrides a shared
/// one: both stay, labelled as a conflict.
pub fn select_memory<'a>(
    entries: impl IntoIterator<Item = &'a MemoryEntry>,
    reader: &MemoryReader,
    statuses: Option<&[MemoryStatus]>,
) -> ScopedMemory {
    let statuses = statuses.unwrap_or(&[MemoryStatus::Active]);
    let mut kept: Vec<&MemoryEntry> = Vec::new();
    let mut overridden = Vec::new();
    let mut conflicts = Vec::new();
    let mut by_topic: HashMap<&str, Vec<&MemoryEntry>> = HashMap::new();
    for entry in entries {
        if !statuses.contains(&entry.status) || !memory_in_scope(entry, reader) {
            continue;
        }
        match &entry.topic {
            None => kept.push(entry),
            Some(topic) => by_topic.entry(topic).or_default().push(entry),
        }
    }
    let mut topics: Vec<_> = by_topic.into_iter().collect();
    topics.sort_by(|(a, _), (b, _)| compare(a, b));
    for (topic, entries) in topics {
        let (of_all, own): (Vec<_>, Vec<_>) = entries.into_iter().partition(|entry| shared(entry));
        let mut winners: [Vec<&MemoryEntry>; 2] = [Vec::new(), Vec::new()];
        for (mut group, winners) in [of_all, own].into_iter().zip(&mut winners) {
            group.sort_by(|a, b| order(a, b));
            let Some(first) = group.first().copied() else {
                continue;
            };
            let best = place_rank(&first.place);
            let (narrowest, wider): (Vec<_>, Vec<_>) =
                group.into_iter().partition(|entry| place_rank(&entry.place) == best);
            overridden.extend(wider.into_iter().map(|entry| OverriddenMemory {
                entry: entry.clone(),
                by: first.id.clone(),
            }));
            if narrowest.len() > 1 {
                conflicts.push(MemoryConflict {
                    topic: topic.to_owned(),
                    kind: MemoryConflictKind::SamePrecedence,
                    entry_ids: narrowest.iter().map(|entry| entry.id.clone()).collect(),
                });
            }
            kept.extend(&narrowest);
            *winners = narrowest;
        }
        let [of_all, own] = winners;
        if !of_all.is_empty() && !own.is_empty() {
            conflicts.push(MemoryConflict {
                topic: topic.to_owned(),
                kind: MemoryConflictKind::PersonalVsShared,
                entry_ids: of_all.iter().chain(&own).map(|entry| entry.id.clone()).collect(),
            });
        }
    }
    kept.sort_by(|a, b| order(a, b));
    ScopedMemory {
        entries: kept.into_iter().cloned().collect(),
        overridden,
        conflicts,
    }
}
