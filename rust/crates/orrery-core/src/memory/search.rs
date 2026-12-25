//! Memory search (#1398, experimental flag `project-memory`; ADR 0012): what an agent step finds
//! when it asks project memory a question mid-turn, through Orrery's `memory_search` tool.
//!
//! It searches only what the brief could draw on: the entries the scope filter (`select_memory`)
//! let through for the step's reader and place, active ones only, and private ones only when the
//! workspace allows them in a brief. Each line is shown as the brief shows it (`brief_line`).
//!
//! Ranking is lexical: an entry scores for each distinct query term found in its text, why or
//! topic (a topic match counts double), and ties are broken as the brief breaks them (`rank_notes`:
//! place, kind, trust, confirmations and reads, recency). Entries matching no term are not returned.
//! Bounded: at most `limit` results, and at most `max_chars` characters of text, footer included.

use std::collections::HashSet;

use orrery_js::{regexp, string};

use super::brief::one_line;
use super::{MemoryEntry, MemoryEntryRef, MemoryRankCounts, MemoryStatus, MemoryVisibility, brief_line, rank_notes};

/// The default and largest number of results one search returns.
pub const MEMORY_SEARCH_LIMIT: i64 = 8;
pub const MEMORY_SEARCH_MAX_LIMIT: i64 = 20;
/// The most text one search returns, header included.
pub const MEMORY_SEARCH_MAX_CHARS: i64 = 4000;
/// The longest query that is read; the rest is ignored.
pub const MEMORY_SEARCH_MAX_QUERY_CHARS: usize = 500;
/// At most this many distinct terms of a query count.
const MAX_TERMS: usize = 32;

#[derive(Clone, Copy)]
pub struct MemorySearchOptions<'a> {
    pub query: &'a str,
    /// Now (ISO), for ages.
    pub now: &'a str,
    /// Whether the workspace allows private entries in a brief, and so in a search. Default: not.
    pub allow_private: bool,
    /// Clamped to 1..`MEMORY_SEARCH_MAX_LIMIT`; default `MEMORY_SEARCH_LIMIT`.
    pub limit: Option<i64>,
    /// At most `MEMORY_SEARCH_MAX_CHARS`.
    pub max_chars: Option<i64>,
    /// Each entry's counters (#1404), which break ties as the brief ranks notes.
    pub counts: Option<MemoryRankCounts<'a>>,
}

impl<'a> MemorySearchOptions<'a> {
    pub fn new(query: &'a str, now: &'a str) -> Self {
        MemorySearchOptions {
            query,
            now,
            allow_private: false,
            limit: None,
            max_chars: None,
            counts: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemorySearchResult {
    /// What the agent is answered.
    pub text: String,
    /// What it was shown: ids and revisions, never text.
    pub entries: Vec<MemoryEntryRef>,
    /// Matching entries left out: over the limit or the size cap.
    pub omitted: i64,
}

/// Lower-case words of two or more letters or digits.
pub fn search_terms(text: &str) -> Vec<String> {
    let text = string::slice(text, 0, Some(MEMORY_SEARCH_MAX_QUERY_CHARS as isize)).to_lowercase();
    let mut seen = HashSet::new();
    regexp!(r"[\p{L}\p{N}]{2,}", "gu")
        .match_all(&text)
        .iter()
        .map(|found| found.text().to_owned())
        .filter(|word| seen.insert(word.clone()))
        .take(MAX_TERMS)
        .collect()
}

/// Search `entries` (what `select_memory` returned for the step's reader) for `options.query`.
pub fn search_memory(entries: &[MemoryEntry], options: &MemorySearchOptions<'_>) -> MemorySearchResult {
    let terms = search_terms(options.query);
    let limit = options
        .limit
        .unwrap_or(MEMORY_SEARCH_LIMIT)
        .clamp(1, MEMORY_SEARCH_MAX_LIMIT) as usize;
    let max_chars = options
        .max_chars
        .unwrap_or(MEMORY_SEARCH_MAX_CHARS)
        .min(MEMORY_SEARCH_MAX_CHARS);
    let mut scored: Vec<(&MemoryEntry, usize)> = entries
        .iter()
        .filter(|entry| {
            entry.status == MemoryStatus::Active
                && (options.allow_private || entry.visibility == MemoryVisibility::Shareable)
        })
        .map(|entry| (entry, score(entry, &terms)))
        .filter(|(_, score)| *score > 0)
        .collect();
    scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| rank_notes(options.counts, a.0, b.0)));
    let query = clip(options.query);
    let header = if scored.is_empty() {
        format!("No project memory notes match \"{query}\".")
    } else {
        format!("Project memory notes matching \"{query}\", best first. Weigh an inferred or old note accordingly.")
    };
    let mut lines = Vec::new();
    let mut shown = Vec::new();
    let length = |text: &str| string::len(text) as i64;
    let mut size = length(&header);
    for (entry, _) in &scored {
        if shown.len() >= limit {
            break;
        }
        let line = brief_line(entry, options.now);
        if size + 1 + length(&line) > max_chars {
            break;
        }
        size += 1 + length(&line);
        lines.push(line);
        shown.push(*entry);
    }
    // The cap holds for the whole answer, footer included: drop the last line kept until it fits.
    let render = |lines: &[String]| {
        let omitted = scored.len() - lines.len();
        let mut text = header.clone();
        for line in lines {
            text.push('\n');
            text.push_str(line);
        }
        if omitted > 0 {
            let s = if omitted == 1 { "" } else { "s" };
            text.push_str(&format!("\n({omitted} more matching note{s} left out.)"));
        }
        text
    };
    let mut text = render(&lines);
    while !shown.is_empty() && length(&text) > max_chars {
        shown.pop();
        lines.pop();
        text = render(&lines);
    }
    MemorySearchResult {
        text,
        omitted: (scored.len() - shown.len()) as i64,
        entries: shown.into_iter().map(Into::into).collect(),
    }
}

fn score(entry: &MemoryEntry, terms: &[String]) -> usize {
    if terms.is_empty() {
        return 0;
    }
    let body = search_terms(&format!("{} {}", entry.text, entry.why.as_deref().unwrap_or("")));
    let topic = entry.topic.as_deref().map(search_terms).unwrap_or_default();
    terms
        .iter()
        .map(|term| usize::from(body.contains(term)) + 2 * usize::from(topic.contains(term)))
        .sum()
}

/// The query as the answer repeats it: one line, at most 100 characters, no quotes.
fn clip(query: &str) -> String {
    let one = one_line(query).replace('"', "'");
    if string::len(&one) > 100 {
        return format!("{}…", string::slice(&one, 0, Some(100)));
    }
    one
}
