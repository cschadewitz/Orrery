//! The brief (#1396, experimental flag `project-memory`; ADR 0012): what one agent step is told from
//! project memory. Composed from what the scope filter (`select_memory`) let through and nothing
//! else, so the two-axis guarantee holds for every brief.
//!
//! Order: the whole pinned core (L3) first, then active notes, ranked by how closely their place
//! matches the session (repo, then project, then everywhere), then kind, then trust, then how often
//! later work confirmed them and how often they were read (#1404, when the caller has the counts),
//! then recency.
//! (Files and work items touched join the ranking once entries record them, with marks in #1401.)
//! Everything fits a token budget: the core in `MEMORY_CORE_BUDGET_TOKENS`, the whole brief in
//! the step's budget (`MEMORY_BRIEF_BUDGET_TOKENS` by default), checked on the rendered text,
//! footer included. A token is estimated as four characters, rounded up: an estimate, not a
//! guaranteed bound for every language or model's tokenizer.
//!
//! A core over its budget is a configuration error: `strict` composition (tests) fails, and at run
//! time the core keeps its most recently confirmed entries that fit and says how many were left out.
//!
//! Each line shows the entry's kind, trust, age and source, so a session can weigh an unconfirmed
//! note. Private entries are left out unless the workspace allows them (`allow_private`): Orrery does
//! not know whether a repository is public.

use std::cmp::Ordering;

use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_js::string::{self, compare};
use serde::{Deserialize, Serialize};

use super::entry::{place_rank, rank};
use super::{MemoryEntry, MemoryKind, MemoryLevel, MemoryStatus, MemoryTrust, MemoryVisibility};
use crate::peers::time::ms;
use crate::util::hash::sha256;

/// The pinned core's budget: one figure for the plan's "a few hundred" and "about 2,000" (#1396).
pub const MEMORY_CORE_BUDGET_TOKENS: i64 = 500;
/// A step's whole brief, core included, unless the caller states another.
pub const MEMORY_BRIEF_BUDGET_TOKENS: i64 = 1500;

const KIND_ORDER: [MemoryKind; 6] = [
    MemoryKind::Convention,
    MemoryKind::Preference,
    MemoryKind::Lesson,
    MemoryKind::Rationale,
    MemoryKind::Context,
    MemoryKind::Person,
];
const TRUST_ORDER: [MemoryTrust; 3] = [MemoryTrust::Stated, MemoryTrust::Confirmed, MemoryTrust::Inferred];

pub fn estimate_tokens(text: &str) -> i64 {
    (string::len(text) as i64 + 3) / 4
}

/// An entry's counters as ranking reads them (`promotion`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryRankCount {
    pub reads: i64,
    pub confirmations: i64,
}

/// How often an entry was confirmed and read, for ranking, by its id.
pub type MemoryRankCounts<'a> = &'a dyn Fn(&str) -> MemoryRankCount;

#[derive(Clone, Copy)]
pub struct BriefOptions<'a> {
    /// Now (ISO), for ages.
    pub now: &'a str,
    /// The step's budget for the whole brief, in tokens.
    pub budget_tokens: Option<i64>,
    /// Whether the workspace allows private entries in a brief. Default: not.
    pub allow_private: bool,
    /// Fail when the core alone is over its budget, instead of trimming it. Tests set it.
    pub strict: bool,
    /// Each entry's counters (#1404), which rank notes of equal place, kind and trust.
    pub counts: Option<MemoryRankCounts<'a>>,
}

impl<'a> BriefOptions<'a> {
    pub fn at(now: &'a str) -> Self {
        BriefOptions {
            now,
            budget_tokens: None,
            allow_private: false,
            strict: false,
            counts: None,
        }
    }
}

/// An entry as an agent was shown it: its id and revision, never its text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryEntryRef {
    pub id: String,
    pub revision: String,
}

impl From<&MemoryEntry> for MemoryEntryRef {
    fn from(entry: &MemoryEntry) -> Self {
        MemoryEntryRef {
            id: entry.id.clone(),
            revision: entry.updated_at.clone(),
        }
    }
}

/// What a step was given: ids and revisions, never text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefRecord {
    pub entries: Vec<MemoryEntryRef>,
    /// sha256 of the brief's text.
    pub hash: String,
}

/// In scope but left out: over budget, or private without the allowance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefOmitted {
    pub over: i64,
    pub private: i64,
    pub core: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryBrief {
    pub text: String,
    pub tokens: i64,
    pub record: BriefRecord,
    pub omitted: BriefOmitted,
}

const HEADER: &str = "## What Orrery remembers for this work\n\n\
    Notes from earlier work in this scope. Each says how far it is trusted and how old it is; weigh an \
    inferred or old note accordingly, and prefer what you see in the code when they disagree.\n";

/// The brief for one step from `entries` (what `select_memory` returned for the step's reader).
/// `None` when nothing is left to tell.
pub fn compose_brief(entries: &[MemoryEntry], options: &BriefOptions<'_>) -> Result<Option<MemoryBrief>> {
    let budget = options.budget_tokens.unwrap_or(MEMORY_BRIEF_BUDGET_TOKENS);
    let active = || entries.iter().filter(|entry| entry.status == MemoryStatus::Active);
    let shown = || active().filter(|entry| options.allow_private || entry.visibility == MemoryVisibility::Shareable);
    let private = (active().count() - shown().count()) as i64;
    let (mut core, mut notes): (Vec<_>, Vec<_>) = shown().partition(|entry| entry.level == MemoryLevel::L3);
    core.sort_by(|a, b| by_recency(a, b));
    notes.sort_by(|a, b| rank_notes(options.counts, a, b));

    struct Kept<'a> {
        entry: &'a MemoryEntry,
        core: bool,
        line: String,
    }
    let core_budget = MEMORY_CORE_BUDGET_TOKENS.min(budget);
    let mut kept: Vec<Kept<'_>> = Vec::new();
    let mut used = estimate_tokens(HEADER) + 2;
    let mut core_used = 0;
    let mut omitted = BriefOmitted {
        private,
        ..BriefOmitted::default()
    };
    for entry in core {
        let line = brief_line(entry, options.now);
        let cost = estimate_tokens(&line) + 1;
        if core_used + cost > core_budget || used + cost > budget {
            if options.strict {
                return Err(OrreryError::new(
                    ErrorCode::MemoryInvalid,
                    format!("the pinned core is over its budget of {core_budget} tokens; unpin an entry"),
                )
                .with_details(json!({ "reason": "core-over-budget", "budget": core_budget })));
            }
            omitted.core += 1;
            continue;
        }
        core_used += cost;
        used += cost;
        kept.push(Kept {
            entry,
            core: true,
            line,
        });
    }
    for entry in notes {
        let line = brief_line(entry, options.now);
        let cost = estimate_tokens(&line) + 1;
        if used + cost > budget {
            omitted.over += 1;
            continue;
        }
        used += cost;
        kept.push(Kept {
            entry,
            core: false,
            line,
        });
    }
    // The per-line counts above are an estimate; the rendered text, footer included, is what must
    // fit. Drop the last line kept (a note before a pinned one) until it does.
    let render = |kept: &[Kept<'_>], core_left: i64| {
        let lines: Vec<&str> = kept.iter().map(|kept| kept.line.as_str()).collect();
        let footer = if core_left == 0 {
            String::new()
        } else {
            let s = if core_left == 1 { "" } else { "s" };
            format!("\n({core_left} pinned note{s} left out: over budget.)")
        };
        format!("{HEADER}\n{}{footer}", lines.join("\n"))
    };
    let mut text = render(&kept, omitted.core);
    while !kept.is_empty() && estimate_tokens(&text) > budget {
        let index = kept.iter().rposition(|kept| !kept.core).unwrap_or(kept.len() - 1);
        if kept.remove(index).core {
            omitted.core += 1;
        } else {
            omitted.over += 1;
        }
        text = render(&kept, omitted.core);
    }
    if kept.is_empty() {
        return Ok(None);
    }
    Ok(Some(MemoryBrief {
        tokens: estimate_tokens(&text),
        record: BriefRecord {
            entries: kept.iter().map(|kept| kept.entry.into()).collect(),
            hash: sha256(&text),
        },
        text,
        omitted,
    }))
}

/// Text on one line: every run of white space is one space, and none at either end.
pub(super) fn one_line(text: &str) -> String {
    let words: Vec<&str> = text.split(string::is_space).filter(|word| !word.is_empty()).collect();
    words.join(" ")
}

/// One entry as the brief shows it: `- [kind · trust · age · source] text`.
pub fn brief_line(entry: &MemoryEntry, now: &str) -> String {
    let pinned = if entry.level == MemoryLevel::L3 { "pinned · " } else { "" };
    let (kind, trust) = (entry.kind, entry.trust);
    let age = age(entry.last_confirmed.as_deref().unwrap_or(&entry.valid_from), now);
    // The schema holds every entry to at least one source.
    let source = entry.sources.first().map_or("", |source| source.kind.as_str());
    format!("- [{pinned}{kind} · {trust} · {age} · from {source}] {}", one_line(&entry.text))
}

fn age(from: &str, now: &str) -> String {
    let days = ((ms(now) - ms(from)) / 86_400_000.0).floor();
    if !days.is_finite() || days < 1.0 {
        return "today".to_owned();
    }
    if days < 60.0 {
        return format!("{days}d old");
    }
    format!("{}mo old", (days / 30.0).floor())
}

fn recency(entry: &MemoryEntry) -> &str {
    entry.last_confirmed.as_deref().unwrap_or(&entry.updated_at)
}

fn by_recency(a: &MemoryEntry, b: &MemoryEntry) -> Ordering {
    compare(recency(b), recency(a)).then_with(|| compare(&a.id, &b.id))
}

/// How notes are ranked, in a brief and among a search's equal scores: place (narrowest first),
/// kind, trust, then most confirmed and most read when `counts` is given, then most recent.
pub fn rank_notes(counts: Option<MemoryRankCounts<'_>>, a: &MemoryEntry, b: &MemoryEntry) -> Ordering {
    place_rank(&a.place)
        .cmp(&place_rank(&b.place))
        .then_with(|| rank(&KIND_ORDER, a.kind).cmp(&rank(&KIND_ORDER, b.kind)))
        .then_with(|| rank(&TRUST_ORDER, a.trust).cmp(&rank(&TRUST_ORDER, b.trust)))
        .then_with(|| {
            let Some(counts) = counts else {
                return Ordering::Equal;
            };
            let (a, b) = (counts(&a.id), counts(&b.id));
            b.confirmations.cmp(&a.confirmations).then(b.reads.cmp(&a.reads))
        })
        .then_with(|| by_recency(a, b))
}
