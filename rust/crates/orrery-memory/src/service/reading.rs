//! What a run, a coordinator thread and a person are told: briefs, searches, lists and digests, and
//! the read counters they keep.

use std::collections::HashMap;
use std::sync::Arc;

use indexmap::{IndexMap, IndexSet};
use orrery_base::{OrreryError, Result, finish};
use orrery_core::memory::{
    BriefOptions, MemoryBrief, MemoryCounts, MemoryEntryRef, MemoryHold, MemoryMove, MemoryRankCount, MemoryReader,
    MemorySearchOptions, MemorySearchResult, MemorySessionPlace, MemoryState, ScopedMemory, compose_brief,
    memory_confirmations, memory_entries, memory_moves, search_memory, select_memory,
};
use orrery_js::{date, string};
use orrery_model::{MemoryEntry, MemoryEventPayload, MemoryOriginKind, MemoryOwner, MemoryStatus, MutationActor};
use orrery_store::{MemoryPinDecline, MemoryUsage};

use super::{Kept, MemoryService, added_by, entry_refusal, told};

/// What a brief may hold, beyond its place.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryBriefLimits {
    /// The step's budget for the whole brief, in tokens.
    pub budget_tokens: Option<i64>,
    /// Whether the workspace allows private entries in a brief. Default: not.
    pub allow_private: bool,
    /// Fail when the core alone is over its budget, instead of trimming it. Tests set it.
    pub strict: bool,
}

/// A question to project memory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemorySearchQuery {
    pub query: String,
    /// Whether the workspace allows private entries in a brief, and so in a search. Default: not.
    pub allow_private: bool,
    /// Clamped to 1..`MEMORY_SEARCH_MAX_LIMIT`; default `MEMORY_SEARCH_LIMIT`.
    pub limit: Option<i64>,
    /// At most `MEMORY_SEARCH_MAX_CHARS`.
    pub max_chars: Option<i64>,
}

/// Each entry's two counters (#1404) as one reader can see them, and the pin suggestions a person
/// declined (#1404 part 2).
#[derive(Clone, Debug, Default)]
pub struct MemoryCounters {
    confirmations: HashMap<String, i64>,
    reads: IndexMap<String, MemoryUsage>,
    declines: IndexMap<String, MemoryPinDecline>,
}

impl MemoryCounters {
    /// None for an entry that was never read nor confirmed.
    pub fn counts(&self, entry_id: &str) -> MemoryCounts {
        let read = self.reads.get(entry_id);
        MemoryCounts {
            reads: read.map_or(0, |read| read.reads),
            last_read: read.map(|read| read.last_read.clone()),
            confirmations: self.confirmations.get(entry_id).copied().unwrap_or(0),
        }
    }

    /// The entry's confirmations when a person declined pinning it.
    pub(super) fn declined(&self, entry_id: &str) -> Option<i64> {
        self.declines.get(entry_id).map(|decline| decline.confirmations)
    }

    fn rank(&self, entry_id: &str) -> MemoryRankCount {
        let counts = self.counts(entry_id);
        MemoryRankCount {
            reads: counts.reads,
            confirmations: counts.confirmations,
        }
    }
}

/// The period a digest covers by default: a week (#1403).
pub const MEMORY_DIGEST_PERIOD_MS: i64 = 7 * 24 * 3_600_000;

/// The period a digest is asked for: up to now, and a week back from its end, where not given.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryDigestPeriod {
    pub since: Option<String>,
    pub until: Option<String>,
}

/// A note the admission policy made active.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryAdmitted {
    pub entry_id: String,
    pub at: String,
    /// Absent once forgotten.
    pub entry: Option<Arc<MemoryEntry>>,
    pub undoable: bool,
}

/// A waiting proposal that a `memory.admitting` gate held.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryHeldNote {
    pub entry_id: String,
    pub hold: Arc<MemoryHold>,
}

/// What was learned in a period ([`MemoryService::digest`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryDigest {
    pub since: String,
    pub until: String,
    /// Notes the admission policy made active then, newest last.
    pub admitted: Vec<MemoryAdmitted>,
    /// Proposals still waiting for a person.
    pub waiting: Vec<Arc<MemoryEntry>>,
    /// Which of `waiting` a `memory.admitting` gate held (#1941, experimental flag `hooks`), by the
    /// gate's id and fixed codes only. Empty when none was.
    pub held: Vec<MemoryHeldNote>,
}

/// The ids of the entries `state` holds.
pub(super) fn live(state: &MemoryState) -> IndexSet<String> {
    state.entries.keys().cloned().collect()
}

impl MemoryService {
    /// What `person`'s sessions in `place` are told from the notes in `statuses` (`active` by default).
    pub(super) async fn scoped(
        &self,
        person: Option<String>,
        place: &MemorySessionPlace,
        statuses: Option<&[MemoryStatus]>,
    ) -> Result<ScopedMemory> {
        let entries = self.entries_for(person.as_deref()).await?;
        let reader = MemoryReader {
            person,
            place: place.clone(),
        };
        Ok(select_memory(entries.iter().map(|entry| &**entry), &reader, statuses))
    }

    /// What run `run_id`, in `place`, may be told: shared entries, and its person's own.
    pub async fn for_run(&self, run_id: &str, place: &MemorySessionPlace) -> Result<ScopedMemory> {
        let person = self.person_for_run(run_id).await?;
        self.scoped(person, place, None).await
    }

    /// The brief for a step of run `run_id` in `place` (#1396): what the run may be told
    /// ([`for_run`](Self::for_run)), composed under the step's budget.
    pub async fn brief_for_run(
        &self,
        run_id: &str,
        place: &MemorySessionPlace,
        limits: MemoryBriefLimits,
    ) -> Result<Option<MemoryBrief>> {
        let person = self.person_for_run(run_id).await?;
        self.brief_of(person, place, limits).await
    }

    /// The brief for a coordinator thread of `actor` in `place` (#1905): the same brief a step of a
    /// run working for `actor`'s person gets, from shared entries and that person's own. An actor
    /// that maps to no person is told shared entries only.
    pub async fn brief_for_actor(
        &self,
        actor: &MutationActor,
        place: &MemorySessionPlace,
        limits: MemoryBriefLimits,
    ) -> Result<Option<MemoryBrief>> {
        self.open()?;
        self.brief_of(self.person_of(Some(actor)), place, limits).await
    }

    async fn brief_of(
        &self,
        person: Option<String>,
        place: &MemorySessionPlace,
        limits: MemoryBriefLimits,
    ) -> Result<Option<MemoryBrief>> {
        let scoped = self.scoped(person.clone(), place, None).await?;
        let counters = self.counts_or_none(person.as_deref()).await;
        let now = self.iso_now();
        let rank = counters.as_ref().map(|counters| |id: &str| counters.rank(id));
        let brief = compose_brief(
            &scoped.entries,
            &BriefOptions {
                now: &now,
                budget_tokens: limits.budget_tokens,
                allow_private: limits.allow_private,
                strict: limits.strict,
                counts: rank.as_ref().map(|rank| rank as _),
            },
        )?;
        if let Some(brief) = &brief {
            self.record_reads(person, &brief.record.entries).await;
        }
        Ok(brief)
    }

    /// A search by a step of run `run_id` in `place` (#1398): over what the run may be told
    /// ([`for_run`](Self::for_run)), exactly what its brief could draw on, private entries only with
    /// `allow_private`.
    pub async fn search_for_run(
        &self,
        run_id: &str,
        place: &MemorySessionPlace,
        query: &MemorySearchQuery,
    ) -> Result<MemorySearchResult> {
        let person = self.person_for_run(run_id).await?;
        self.search_of(person, place, query).await
    }

    /// A search by a coordinator thread of `actor` in `place` (#1905): over exactly what its brief
    /// could draw on ([`brief_for_actor`](Self::brief_for_actor)), private entries only with
    /// `allow_private`.
    pub async fn search_for_actor(
        &self,
        actor: &MutationActor,
        place: &MemorySessionPlace,
        query: &MemorySearchQuery,
    ) -> Result<MemorySearchResult> {
        self.open()?;
        self.search_of(self.person_of(Some(actor)), place, query).await
    }

    async fn search_of(
        &self,
        person: Option<String>,
        place: &MemorySessionPlace,
        query: &MemorySearchQuery,
    ) -> Result<MemorySearchResult> {
        let scoped = self.scoped(person.clone(), place, None).await?;
        let counters = self.counts_or_none(person.as_deref()).await;
        let now = self.iso_now();
        let rank = counters.as_ref().map(|counters| |id: &str| counters.rank(id));
        let result = search_memory(
            &scoped.entries,
            &MemorySearchOptions {
                query: &query.query,
                now: &now,
                allow_private: query.allow_private,
                limit: query.limit,
                max_chars: query.max_chars,
                counts: rank.as_ref().map(|rank| rank as _),
            },
        );
        self.record_reads(person, &result.entries).await;
        Ok(result)
    }

    /// Each entry's two counters (#1404) as `person` can see them: reads from beside each journal,
    /// confirmations counted from the journal itself. With them, the pin suggestions a person
    /// declined (#1404 part 2).
    pub async fn counts_for(&self, person: Option<&str>) -> Result<MemoryCounters> {
        let mut counters = MemoryCounters::default();
        let mut sources = vec![(
            self.journal().read(self.workspace()).await?,
            self.journal().usage(),
            self.workspace().to_owned(),
        )];
        if let Some(home) = self.home_for(person).await? {
            sources.push((home.read().await?, home.usage(), home.id().to_owned()));
        }
        for (events, usage, id) in sources {
            for (entry, n) in memory_confirmations(&events) {
                *counters.confirmations.entry(entry).or_default() += n;
            }
            counters.reads.extend(usage.read(&id).await?);
            counters.declines.extend(usage.declines(&id).await?);
        }
        Ok(counters)
    }

    /// The counters for ranking, or none when they cannot be read: a brief never fails for them.
    async fn counts_or_none(&self, person: Option<&str>) -> Option<MemoryCounters> {
        self.counts_for(person).await.ok()
    }

    /// Count one read of each entry a brief or a search carried, beside the journal that holds it.
    /// Advisory: a failure to count is not the step's failure, and is not retried.
    async fn record_reads(&self, person: Option<String>, shown: &[MemoryEntryRef]) {
        if shown.is_empty() {
            return;
        }
        let (this, at) = (self.clone(), self.iso_now());
        let ids: Vec<_> = shown.iter().map(|entry| entry.id.clone()).collect();
        // Counts are advisory (`orrery_store::memory_usage`): the step has its brief either way.
        let _ = finish(async move { this.try_record_reads(person.as_deref(), &ids, &at).await }).await;
    }

    async fn try_record_reads(&self, person: Option<&str>, ids: &[String], at: &str) -> Result<()> {
        let held =
            |live: &IndexSet<String>| -> Vec<String> { ids.iter().filter(|id| live.contains(*id)).cloned().collect() };
        let here = live(&self.journal_state(Kept::Workspace).await?);
        let ids_here = held(&here);
        if !ids_here.is_empty() {
            let usage = self.journal().usage();
            usage.record(self.workspace(), &ids_here, at, &here).await?;
        }
        if let Some(home) = self.home_for(person).await? {
            let there = live(&home.state().await?);
            let ids_there = held(&there);
            if !ids_there.is_empty() {
                home.usage().record(home.id(), &ids_there, at, &there).await?;
            }
        }
        Ok(())
    }

    /// The current entries of the workspace journal and, for the home's person, the home's.
    pub async fn entries_for(&self, person: Option<&str>) -> Result<Vec<Arc<MemoryEntry>>> {
        let mut entries = memory_entries(&self.journal_state(Kept::Workspace).await?);
        if let Some(home) = self.home_for(person).await? {
            entries.extend(memory_entries(&home.state().await?));
        }
        Ok(entries)
    }

    /// Every entry `actor` may see, whatever its status or place: shared entries, and its person's
    /// own. Another person's entries are never listed, and nobody sees shared entries only (#1397).
    pub async fn list(&self, actor: &MutationActor) -> Result<Vec<Arc<MemoryEntry>>> {
        self.open()?;
        let person = self.person_of(Some(actor));
        let mut entries = self.entries_for(person.as_deref()).await?;
        entries.retain(|entry| told(&entry.owner, person.as_deref()));
        entries
            .sort_by(|a, b| string::compare(&a.created_at, &b.created_at).then_with(|| string::compare(&a.id, &b.id)));
        Ok(entries)
    }

    /// One entry `actor` may see, or `not-found`: another person's entry is not found either.
    pub async fn get(&self, actor: &MutationActor, entry_id: &str) -> Result<Arc<MemoryEntry>> {
        let entries = self.list(actor).await?;
        let found = entries.into_iter().find(|entry| entry.id == entry_id);
        found.ok_or_else(|| entry_refusal("not-found", format!("no memory entry {entry_id}"), entry_id))
    }

    /// The moves an entry `actor` may see has made, oldest first (#1407), or `not-found` exactly as
    /// [`get`](Self::get) answers. Whether it is still there is decided by the same read of the journal
    /// its moves come from, so a forget that lands after `get` ends the history too, its purge done or
    /// not. Whose it is never changes, so that is `get`'s to decide.
    pub async fn history(&self, actor: &MutationActor, entry_id: &str) -> Result<Vec<MemoryMove>> {
        self.get(actor, entry_id).await?;
        let kept = self.find(entry_id, false).await?.kept;
        let moves = memory_moves(&self.journal_events(kept).await?, entry_id);
        if moves.is_empty() {
            return Err(entry_refusal(
                "not-found",
                format!("no memory entry {entry_id}"),
                entry_id,
            ));
        }
        Ok(moves)
    }

    /// What was learned for `actor` in a period (#1403): the notes the admission policy made active,
    /// each with whether it can still be undone, and the proposals still waiting for a person. Read
    /// when asked; Orrery has no clock of its own to send it weekly.
    pub async fn digest(&self, actor: &MutationActor, period: MemoryDigestPeriod) -> Result<MemoryDigest> {
        self.open()?;
        let person = self.person_of(Some(actor));
        let mine = |owner: &MemoryOwner| told(owner, person.as_deref());
        let until = period.until.unwrap_or_else(|| self.iso_now());
        let since = match period.since {
            Some(since) => since,
            None => {
                let until = date::parse(&until).ok_or_else(|| OrreryError::plain("Invalid time value"))?;
                date::to_iso_string(until - MEMORY_DIGEST_PERIOD_MS)
            }
        };
        let state = self.journal_state(Kept::Workspace).await?;
        let mut admitted = Vec::new();
        // Who owns each entry, from its add: a purge keeps the owner, so a forgotten admission is
        // shown only to whom the note was shown before.
        let mut owners: HashMap<String, MemoryOwner> = HashMap::new();
        for event in self.journal_events(Kept::Workspace).await? {
            owners.extend(
                added_by(&event)
                    .into_iter()
                    .map(|(id, owner)| (id.to_owned(), owner.clone())),
            );
            let MemoryEventPayload::MemoryActivated(activated) = event.payload else {
                continue;
            };
            if event.origin.kind != MemoryOriginKind::Policy || event.at < since || event.at > until {
                continue;
            }
            let entry_id = activated.entry_id;
            let entry = state.entries.get(&entry_id).cloned();
            let owner = entry
                .as_ref()
                .map(|entry| &entry.owner)
                .or_else(|| owners.get(&entry_id));
            if !owner.is_some_and(mine) {
                continue;
            }
            admitted.push(MemoryAdmitted {
                undoable: entry.as_ref().is_some_and(|entry| entry.status == MemoryStatus::Active),
                at: event.at,
                entry_id,
                entry,
            });
        }
        let mut waiting = memory_entries(&state);
        waiting
            .retain(|entry| entry.status == MemoryStatus::Proposed && mine(&entry.owner) && entry.created_at <= until);
        // Which of them a `memory.admitting` gate held (#1941), from the journal: only what this
        // reader is shown waiting.
        let held = (waiting.iter())
            .filter_map(|entry| {
                let hold = state.held.get(&entry.id)?.clone();
                let entry_id = entry.id.clone();
                Some(MemoryHeldNote { entry_id, hold })
            })
            .collect();
        Ok(MemoryDigest {
            since,
            until,
            admitted,
            waiting,
            held,
        })
    }
}
