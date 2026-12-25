//! Consolidation's writes (#1402): what survived its check, as one event in the workspace journal.

use orrery_base::{ErrorCode, OrreryError, Result, finish, json};
use orrery_core::memory::{CheckedCandidate, ConsolidationCheck, MemorySessionPlace, MemoryState};
use orrery_model::{
    MemoryEntry, MemoryEvent, MemoryEventInput, MemoryEventMemoryConsolidated, MemoryOrigin, MemoryOriginKind,
    MemoryOwner, MemoryOwnerUser, MemoryPlace, MemoryStatus,
};
use orrery_store::{MemoryAppendOptions, UniqueAppend};

use super::writing::{MemoryNote, holds_secret, parse_topic};
use super::{Kept, MemoryService, refusal, told};

/// Who a consolidation works for, and the notes it is shown and reconciled with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsolidationReader {
    pub person: String,
    pub principal: String,
    pub entries: Vec<MemoryEntry>,
}

impl ConsolidationReader {
    /// Whether a consolidation may replace or confirm `entry`. It writes to the workspace journal
    /// only: a user's note placed everywhere is kept in their home, where it can be neither replaced
    /// nor confirmed by one.
    pub fn writable(entry: &MemoryEntry) -> bool {
        !matches!(
            (&entry.owner, &entry.place),
            (MemoryOwner::User(_), MemoryPlace::Everywhere(_))
        )
    }
}

#[derive(Clone)]
pub struct ConsolidateOptions {
    pub agent_id: String,
    pub consolidation_run_id: String,
    /// Names the request and its evidence (`MemoryEvidenceResult.key`); the journal takes each once.
    pub key: String,
    /// Its secrets are redacted from the text; its guard runs under the journal's lock just before
    /// the write.
    pub append: MemoryAppendOptions,
}

/// A candidate left out: its note is no longer one the consolidation may replace or confirm.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefusedCandidate {
    pub index: i64,
    pub reason: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConsolidationWritten {
    pub proposed: Vec<String>,
    pub confirmed: Vec<String>,
    pub refused: Vec<RefusedCandidate>,
    /// It was written before, and this changed nothing.
    pub replayed: bool,
}

/// One consolidation's event, being built over the journal as it stands.
struct Batch<'a> {
    state: &'a MemoryState,
    person: &'a str,
    entries: Vec<MemoryEntry>,
    confirmed: Vec<String>,
    refused: Vec<RefusedCandidate>,
    owners: Vec<MemoryOwner>,
}

impl Batch<'_> {
    /// Whether candidate `index` may be about `entry_id`, whose status must be one of `statuses`.
    fn usable(&mut self, entry_id: &str, index: i64, statuses: &[MemoryStatus]) -> bool {
        let reason = match self.state.entries.get(entry_id) {
            None => format!("entry {entry_id} is not kept where this consolidation writes"),
            Some(target) if !told(&target.owner, Some(self.person)) => {
                format!("entry {entry_id} is another person's")
            }
            Some(target) if !statuses.contains(&target.status) => {
                format!("entry {entry_id} is {}", target.status.as_str())
            }
            Some(target) => {
                self.owners.push(target.owner.clone());
                return true;
            }
        };
        self.refused.push(RefusedCandidate { index, reason });
        false
    }
}

impl MemoryService {
    /// Who a consolidation of the request run `run_id` (#1402) works for, the notes it is shown and
    /// reconciled with (those the run's person may see in `place`, of any status but superseded), and
    /// which of them it may replace or confirm. `None` when the run works for nobody: its record is
    /// consolidated for no one.
    pub async fn consolidation_reader(
        &self,
        run_id: &str,
        place: &MemorySessionPlace,
    ) -> Result<Option<ConsolidationReader>> {
        self.open()?;
        let Some(owner) = self.owner_of_run(run_id).await? else {
            return Ok(None);
        };
        let statuses = [MemoryStatus::Active, MemoryStatus::Stale, MemoryStatus::Proposed];
        let scoped = self.scoped(Some(owner.person.clone()), place, Some(&statuses)).await?;
        // Overridden entries are still notes the person has: a candidate repeating one adds nothing.
        let mut entries = scoped.entries;
        entries.extend(scoped.overridden.into_iter().map(|item| item.entry));
        Ok(Some(ConsolidationReader {
            person: owner.person,
            principal: owner.principal,
            entries,
        }))
    }

    /// Whether the workspace journal holds a consolidation under `key` (#1402).
    pub async fn consolidated(&self, key: &str) -> Result<bool> {
        self.open()?;
        let state = self.journal_state(Kept::Workspace).await?;
        Ok(state.consolidated.contains_key(key))
    }

    /// Write what survived a consolidation's check (#1402) for the person request run `run_id` works
    /// for, as one `memory.consolidated` event in the workspace journal, so it lands whole or not at
    /// all: each `add`, `update` and `supersede` as a proposal (private to that person, inferred,
    /// placed where the run works, sourced to the events it cites, an `update` or `supersede` naming
    /// the note it would replace), and each `confirm` as a confirmation of an active note. Nothing
    /// here makes a note active: that is the admission policy's (#1403).
    ///
    /// The journal takes each `options.key` once, so a consolidation retried after it was written (a
    /// crash before it was acknowledged, a restart) writes nothing and answers `replayed`. When the
    /// guard refuses, nothing is written. A candidate whose note is no longer one it may replace or
    /// confirm is left out and reported in `refused`.
    ///
    /// The text is the consolidator's and untrusted: the secrets are redacted from it, and a topic
    /// holding one is dropped.
    pub async fn consolidate(
        &self,
        run_id: &str,
        place: &MemorySessionPlace,
        check: ConsolidationCheck,
        options: ConsolidateOptions,
    ) -> Result<ConsolidationWritten> {
        self.open()?;
        let (this, run_id, place) = (self.clone(), run_id.to_owned(), place.clone());
        finish(async move { this.do_consolidate(&run_id, &place, &check, &options).await }).await
    }

    async fn do_consolidate(
        &self,
        run_id: &str,
        place: &MemorySessionPlace,
        check: &ConsolidationCheck,
        options: &ConsolidateOptions,
    ) -> Result<ConsolidationWritten> {
        let Some(person) = self.person_for_run(run_id).await? else {
            let message = "only a run working for a person is consolidated";
            return Err(refusal("not-a-person", message, json!({ "runId": run_id })));
        };
        let replayed = ConsolidationWritten {
            replayed: true,
            ..ConsolidationWritten::default()
        };
        // The journal may move between reading it and writing (a person's edit): build again then.
        let mut attempt = 0;
        loop {
            let state = self.journal_state(Kept::Workspace).await?;
            // Written before but perhaps never acknowledged: make sure it is on disk, and change nothing.
            if state.consolidated.contains_key(&options.key) {
                self.write_consolidation(options, Vec::new(), Vec::new()).await?;
                return Ok(replayed);
            }
            let batch = self.batch(&state, &person, place, check, options)?;
            let proposed = batch.entries.iter().map(|entry| entry.id.clone()).collect();
            let written = self
                .write_consolidation(options, batch.entries, batch.confirmed.clone())
                .await;
            match written {
                Ok(UniqueAppend { fresh: false, .. }) => return Ok(replayed),
                Ok(UniqueAppend { fresh: true, .. }) => {
                    self.changed(batch.owners);
                    return Ok(ConsolidationWritten {
                        proposed,
                        confirmed: batch.confirmed,
                        refused: batch.refused,
                        replayed: false,
                    });
                }
                // Only the journal's refusal (it moved, or took the key meanwhile) is tried again; a
                // guard that refused, or any other failure, ends the write with nothing written.
                Err(error) if !error.is(ErrorCode::MemoryInvalid) || attempt >= 2 => return Err(error),
                Err(_) => attempt += 1,
            }
        }
    }

    async fn write_consolidation(
        &self,
        options: &ConsolidateOptions,
        entries: Vec<MemoryEntry>,
        confirmed: Vec<String>,
    ) -> Result<UniqueAppend<MemoryEvent>, OrreryError> {
        let input = MemoryEventInput {
            origin: consolidator(options),
            payload: MemoryEventMemoryConsolidated {
                key: options.key.clone(),
                entries,
                confirmed,
            }
            .into(),
        };
        self.journal()
            .append_consolidation(self.workspace(), input, options.append.clone())
            .await
    }

    /// What `check` kept, as it would be written over `state`.
    fn batch<'a>(
        &self,
        state: &'a MemoryState,
        person: &'a str,
        place: &MemorySessionPlace,
        check: &ConsolidationCheck,
        options: &ConsolidateOptions,
    ) -> Result<Batch<'a>> {
        let owner = MemoryOwnerUser {
            principal: person.to_owned(),
        };
        let mut batch = Batch {
            state,
            person,
            entries: Vec::new(),
            confirmed: Vec::new(),
            refused: Vec::new(),
            owners: vec![owner.into()],
        };
        let now = self.iso_now();
        for candidate in &check.kept {
            let note = match candidate {
                CheckedCandidate::Confirm(confirm) => {
                    if batch.usable(&confirm.entry, confirm.index, &[MemoryStatus::Active]) {
                        batch.confirmed.push(confirm.entry.clone());
                    }
                    continue;
                }
                CheckedCandidate::Note(note) => note,
            };
            if let Some(entry) = &note.entry
                && !batch.usable(entry, note.index, &[MemoryStatus::Active, MemoryStatus::Stale])
            {
                continue;
            }
            let secrets = &options.append.secrets;
            let topic = note.topic.clone().filter(|topic| !holds_secret(topic, secrets));
            let proposed = MemoryNote {
                kind: note.kind,
                text: note.text.clone(),
                why: note.why.clone(),
                topic: parse_topic(topic)?,
            };
            let sources = note.sources.clone();
            let mut entry = self.proposal(person, place, proposed, sources, consolidator(options), now.clone());
            entry.replaces = note.entry.clone();
            batch.entries.push(entry);
        }
        Ok(batch)
    }
}

/// The agent that consolidated, in its run.
fn consolidator(options: &ConsolidateOptions) -> MemoryOrigin {
    MemoryOrigin {
        actor: Some(options.agent_id.clone()),
        run_id: Some(options.consolidation_run_id.clone()),
        ..MemoryOrigin::new(MemoryOriginKind::Agent)
    }
}
