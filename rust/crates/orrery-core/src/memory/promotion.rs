//! The promotion ladder's moves (#1404, experimental flag `project-memory`; ADR 0012): rules, not
//! judgment, so every move can be audited. Pure and deterministic: the service applies what
//! `plan_promotion` returns after each consolidation, each move journaled with its reason and the
//! counts that triggered it.
//!
//! Two counters per entry: how often it was read (put into a brief or a search result), kept beside
//! the journal (`orrery-store` memory-usage), and how often later work confirmed it, counted from the
//! journal itself (`memory_confirmations`).
//!
//! The rules, in the order they are applied:
//!
//! 1. **The core keeps its budget.** For every session a reader can be in, the pinned notes (L3) it
//!    would be given must fit the core's budget (`MEMORY_CORE_BUDGET_TOKENS`, measured as the brief
//!    measures them). While one does not, its least-read pinned note goes back to L1 (fewest
//!    reads, then fewest confirmations, then least recently read or confirmed).
//! 2. **Unread guesses fade.** An active inferred L1 note that nothing has confirmed, and that no
//!    brief or search has carried for `fade_days`, is marked stale. A person's confirmation brings
//!    it back.
//! 3. **The core by policy only for named kinds.** An active L1 note read at least `pin_reads` times
//!    and confirmed at least `pin_confirmations` times is pinned by this policy only when its kind is
//!    one the owner named (`memory.promotion.pinKinds`, none by default), a person stated or
//!    confirmed it (never an inferred note), and it fits the core of every session that would see
//!    it. Otherwise it is suggested to the person, who pins it or not. Pinning never unpins another.
//!    A note a person declined to pin is neither pinned nor suggested again until later work
//!    confirms it once more.
//!
//! A note about a person is never pinned by a policy (the configuration refuses that kind).

use std::cmp::Ordering;
use std::collections::HashSet;

use indexmap::{IndexMap, IndexSet};
use orrery_js::string::compare;

use super::{
    MEMORY_CORE_BUDGET_TOKENS, MemoryEntry, MemoryEvent, MemoryKind, MemoryLevel, MemoryPlace, MemoryRankCount,
    MemoryRedactedPayload, MemoryStatus, MemoryTrust, brief_line, estimate_tokens,
};
use crate::peers::time::ms;

/// The promotion policy's name, recorded on every move it makes (`origin.policy`).
pub const MEMORY_PROMOTION_POLICY: &str = "promotion-v1";

/// The starting values (the design's), to be tuned against the benchmark, are its `Default`.
#[derive(Clone, Debug, PartialEq)]
pub struct MemoryPromotionSettings {
    pub pin_kinds: Vec<MemoryKind>,
    pub pin_confirmations: i64,
    pub pin_reads: i64,
    pub fade_days: f64,
}

impl Default for MemoryPromotionSettings {
    fn default() -> Self {
        MemoryPromotionSettings {
            pin_kinds: Vec::new(),
            pin_confirmations: 2,
            pin_reads: 5,
            fade_days: 90.0,
        }
    }
}

/// One entry's two counters.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryCounts {
    pub reads: i64,
    /// When a brief or a search last carried it.
    pub last_read: Option<String>,
    pub confirmations: i64,
}

impl From<&MemoryCounts> for MemoryRankCount {
    fn from(counts: &MemoryCounts) -> Self {
        MemoryRankCount {
            reads: counts.reads,
            confirmations: counts.confirmations,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryPromotionMoveKind {
    /// From L3 to L1.
    Unpin,
    /// From L1 to L3.
    Pin,
    /// Marked stale.
    Fade,
}

impl MemoryPromotionMoveKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unpin => "unpin",
            Self::Pin => "pin",
            Self::Fade => "fade",
        }
    }
    /// The levels a pin or an unpin moves between.
    pub fn levels(self) -> Option<(MemoryLevel, MemoryLevel)> {
        match self {
            Self::Unpin => Some((MemoryLevel::L3, MemoryLevel::L1)),
            Self::Pin => Some((MemoryLevel::L1, MemoryLevel::L3)),
            Self::Fade => None,
        }
    }
}

/// A move this policy makes, with why, and the counts behind it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryPromotionMove {
    pub kind: MemoryPromotionMoveKind,
    pub entry_id: String,
    pub reason: String,
    pub counts: MemoryCounts,
}

/// A note that qualifies for the core but is a person's to pin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryPinSuggestion {
    pub entry_id: String,
    pub reason: String,
    pub counts: MemoryCounts,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryPromotionPlan {
    pub moves: Vec<MemoryPromotionMove>,
    pub suggestions: Vec<MemoryPinSuggestion>,
}

/// How many times later work confirmed each entry, from its journal: each `memory.confirmed`, and
/// each consolidation that named it confirmed (a purged consolidation keeps that list).
pub fn memory_confirmations<'a>(events: impl IntoIterator<Item = &'a MemoryEvent>) -> IndexMap<String, i64> {
    let mut counts = IndexMap::new();
    let mut add = |id: &String| *counts.entry(id.clone()).or_insert(0) += 1;
    for event in events {
        let confirmed = match event {
            MemoryEvent::MemoryConfirmed(event) => {
                add(&event.payload.entry_id);
                continue;
            }
            MemoryEvent::MemoryConsolidated(event) => &event.payload.confirmed,
            MemoryEvent::MemoryRedacted(event) => match &event.payload {
                MemoryRedactedPayload::MemoryConsolidated { confirmed, .. } => confirmed,
                _ => continue,
            },
            _ => continue,
        };
        let mut seen = HashSet::new();
        confirmed.iter().filter(|id| seen.insert(*id)).for_each(&mut add);
    }
    counts
}

#[derive(Clone, Copy)]
pub struct PlanPromotionOptions<'a> {
    /// Now (ISO).
    pub now: &'a str,
    pub settings: &'a MemoryPromotionSettings,
    /// Each entry's counters; an entry not counted has none.
    pub counts: &'a dyn Fn(&str) -> MemoryCounts,
    /// The core's budget, in tokens; `MEMORY_CORE_BUDGET_TOKENS` by default.
    pub core_budget_tokens: Option<i64>,
    /// The entries this pass may move; every other entry is only measured (its pins count against
    /// the budget, and it is never moved, faded or suggested, and its counters are never read).
    /// All by default. A person's pass over their own notes holds the shared ones fixed, so their
    /// private notes never decide a change to a shared one.
    pub movable: Option<&'a dyn Fn(&MemoryEntry) -> bool>,
    /// A pin suggestion a person declined (#1404 part 2): the entry's confirmations then. The
    /// entry is neither pinned by this policy nor suggested again until later work confirms it once
    /// more: a person's no holds until there is new evidence.
    pub declined: Option<&'a dyn Fn(&str) -> Option<i64>>,
}

const DAY_MS: f64 = 86_400_000.0;

fn plural(n: i64, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

fn said(counts: &MemoryCounts) -> String {
    let (reads, confirmations) = (counts.reads, counts.confirmations);
    format!("{}, {}", plural(reads, "read"), plural(confirmations, "confirmation"))
}

/// The latest of `times`, compared as text. An empty one is none.
fn latest<'a>(times: impl IntoIterator<Item = Option<&'a String>>) -> &'a str {
    let times = times.into_iter().flatten().map(String::as_str);
    times.max_by(|a, b| compare(a, b)).unwrap_or("")
}

fn least_read(a: (&MemoryEntry, &MemoryCounts), b: (&MemoryEntry, &MemoryCounts)) -> Ordering {
    let last = |(entry, counts): (&'_ MemoryEntry, &'_ MemoryCounts)| {
        latest([
            counts.last_read.as_ref(),
            entry.last_confirmed.as_ref(),
            Some(&entry.updated_at),
        ])
        .to_owned()
    };
    (a.1.reads.cmp(&b.1.reads))
        .then(a.1.confirmations.cmp(&b.1.confirmations))
        .then_with(|| compare(&last(a), &last(b)))
        .then_with(|| compare(&a.0.id, &b.0.id))
}

/// The pinned core while a plan changes it, measured as the brief of each session measures it.
struct Core<'a> {
    pinned: IndexSet<&'a str>,
    active: &'a [&'a MemoryEntry],
    now: &'a str,
}

impl<'a> Core<'a> {
    fn cost(&self, entry: &MemoryEntry) -> i64 {
        estimate_tokens(&brief_line(entry, self.now)) + 1
    }
    fn seen_in(&self, repo: Option<&str>) -> impl Iterator<Item = &'a MemoryEntry> {
        self.pinned
            .iter()
            .filter_map(|id| self.active.iter().rev().find(|entry| entry.id == **id).copied())
            .filter(move |entry| seen_in(entry, repo))
    }
    fn used(&self, repo: Option<&str>) -> i64 {
        self.seen_in(repo).map(|entry| self.cost(entry)).sum()
    }
}

fn seen_in(entry: &MemoryEntry, repo: Option<&str>) -> bool {
    match &entry.place {
        MemoryPlace::Repo(place) => Some(place.repo.as_str()) == repo,
        MemoryPlace::Everywhere | MemoryPlace::Project(_) => true,
    }
}

/// The moves the ladder's rules make over `entries`, which are measured together as one audience's
/// briefs would hold them. The service makes two passes, so each change stays within the audience
/// of the note it changes: the shared notes alone (what every reader is told), then one person's
/// own notes over the shared ones held fixed (`movable`). Once the shared core fits, a person's own
/// pins can always be brought within the budget without touching a shared note.
pub fn plan_promotion<'a>(
    entries: impl IntoIterator<Item = &'a MemoryEntry>,
    options: &PlanPromotionOptions<'_>,
) -> MemoryPromotionPlan {
    let budget = options.core_budget_tokens.unwrap_or(MEMORY_CORE_BUDGET_TOKENS);
    let settings = options.settings;
    let counts = |entry: &MemoryEntry| (options.counts)(&entry.id);
    let movable = |entry: &MemoryEntry| options.movable.is_none_or(|movable| movable(entry));
    let active: Vec<&MemoryEntry> = entries
        .into_iter()
        .filter(|entry| entry.status == MemoryStatus::Active)
        .collect();
    let mut core = Core {
        pinned: active
            .iter()
            .filter(|entry| entry.level == MemoryLevel::L3)
            .map(|entry| entry.id.as_str())
            .collect(),
        active: &active,
        now: options.now,
    };
    let mut moves = Vec::new();
    let mut suggestions = Vec::new();

    // The sessions a reader can be in, by the repository they name: every repo an active note is
    // placed in, and none. A session sees the notes placed everywhere, in its project, and in its
    // repo; notes of every project held here are counted in each (one workspace per store).
    let repos: IndexSet<&str> = active
        .iter()
        .filter_map(|entry| match &entry.place {
            MemoryPlace::Repo(place) => Some(place.repo.as_str()),
            MemoryPlace::Everywhere | MemoryPlace::Project(_) => None,
        })
        .collect();
    let sessions: Vec<Option<&str>> = std::iter::once(None).chain(repos.into_iter().map(Some)).collect();

    // 1. The core keeps its budget: least read first.
    for repo in &sessions {
        loop {
            let over = core.used(*repo);
            if over <= budget {
                break;
            }
            let pinned: Vec<_> = core
                .seen_in(*repo)
                .filter(|entry| movable(entry))
                .map(|entry| (entry, counts(entry)))
                .collect();
            let drop = pinned.into_iter().min_by(|a, b| least_read((a.0, &a.1), (b.0, &b.1)));
            // Over on fixed notes alone: theirs is the other pass.
            let Some((entry, counts)) = drop else {
                break;
            };
            core.pinned.shift_remove(entry.id.as_str());
            moves.push(MemoryPromotionMove {
                kind: MemoryPromotionMoveKind::Unpin,
                entry_id: entry.id.clone(),
                reason: format!(
                    "the pinned core is over its budget of {budget} tokens ({over}); this was its least-read note ({})",
                    said(&counts)
                ),
                counts,
            });
        }
    }

    // 2. Unread guesses fade.
    let fade_before = ms(options.now) - settings.fade_days * DAY_MS;
    let mut faded = HashSet::new();
    for entry in &active {
        if !movable(entry)
            || entry.level != MemoryLevel::L1
            || entry.trust != MemoryTrust::Inferred
            || entry.last_confirmed.is_some()
        {
            continue;
        }
        let counts = counts(entry);
        if counts.confirmations > 0 || ms(latest([counts.last_read.as_ref(), Some(&entry.updated_at)])) > fade_before {
            continue;
        }
        faded.insert(&entry.id);
        moves.push(MemoryPromotionMove {
            kind: MemoryPromotionMoveKind::Fade,
            entry_id: entry.id.clone(),
            reason: format!(
                "an inferred note nothing has confirmed, and no brief or search has carried for {} days ({})",
                orrery_js::number::to_string(settings.fade_days),
                said(&counts)
            ),
            counts,
        });
    }

    // 3. The core by policy only for named kinds; otherwise a suggestion.
    let mut candidates: Vec<(&MemoryEntry, MemoryCounts)> = active
        .iter()
        .filter(|entry| movable(entry) && entry.level == MemoryLevel::L1 && !faded.contains(&entry.id))
        .map(|entry| (*entry, counts(entry)))
        .filter(|(entry, counts)| {
            let declined = options.declined.and_then(|declined| declined(&entry.id));
            declined.is_none_or(|then| counts.confirmations > then)
                && counts.reads >= settings.pin_reads
                && counts.confirmations >= settings.pin_confirmations
        })
        .collect();
    candidates.sort_by(|a, b| least_read((b.0, &b.1), (a.0, &a.1)));
    for (entry, counts) in candidates {
        let (reads, times) = (plural(counts.reads, "time"), plural(counts.confirmations, "time"));
        let qualifies = format!("read {reads} and confirmed {times}");
        let named = settings.pin_kinds.contains(&entry.kind);
        let cost = core.cost(entry);
        let fits = sessions
            .iter()
            .filter(|repo| seen_in(entry, **repo))
            .all(|repo| core.used(*repo) + cost <= budget);
        let kind = entry.kind;
        if named && entry.trust != MemoryTrust::Inferred && fits {
            core.pinned.insert(&entry.id);
            moves.push(MemoryPromotionMove {
                kind: MemoryPromotionMoveKind::Pin,
                entry_id: entry.id.clone(),
                reason: format!("a {kind} {qualifies}, a kind the owner lets this policy pin"),
                counts,
            });
            continue;
        }
        let why = if !named {
            format!("pinning a {kind} is a person's choice")
        } else if entry.trust == MemoryTrust::Inferred {
            "it is inferred, so a person pins it".to_owned()
        } else {
            "it does not fit the pinned core's budget without unpinning another note".to_owned()
        };
        suggestions.push(MemoryPinSuggestion {
            entry_id: entry.id.clone(),
            reason: format!("{qualifies}; {why}"),
            counts,
        });
    }
    MemoryPromotionPlan { moves, suggestions }
}
