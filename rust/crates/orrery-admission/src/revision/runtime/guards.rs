//! The evidence that the publication of an entry was begun.
//!
//! An attempted publication is not acceptance. A guard records only the ambiguity barrier. Coordinated
//! rollback of the log, guards and retry evidence cannot always be detected; this mechanism never claims
//! protection against rollback of all durable evidence.

use indexmap::IndexMap;
use orrery_base::{Json, Result, json};
use orrery_js::json::to_value;
use orrery_model::generated::events_events::EventJournalCorrelation;
use orrery_store::{ExecutionStore, unavailable};

use super::entry::{digest, publication_uncertain};
use crate::generated::revision_runtime::{
    LEGACY_PUBLICATION_GUARD_SCHEMA, LegacyPublicationGuard, PUBLICATION_GUARD_SCHEMA, PublicationGuard,
};
use crate::revision::input::RevisionBoundary;
use crate::revision::journal::RevisionJournalEntry;

fn address(identity: &[&str]) -> String {
    format!("revision-publication:{}", digest(identity))
}

fn version_address(run_id: &str, destination_id: &str, expected_revision: &str) -> String {
    address(&[run_id, "boundary-version", destination_id, expected_revision])
}

/// Where the guard of `entry` is kept.
pub(super) fn guard_address(run_id: &str, entry: &RevisionJournalEntry) -> String {
    match entry {
        RevisionJournalEntry::Boundary { boundary } => {
            let target = &boundary.target;
            address(&[run_id, "boundary", &target.step_run_id, &target.request_id])
        }
        _ => version_address(run_id, entry.destination_id(), entry.consumed_version()),
    }
}

/// The guard that is written before `entry` is published over `boundary`.
pub(super) fn guard_for(entry: &RevisionJournalEntry, boundary: &RevisionBoundary) -> Json {
    let mut guard = json!({
        "version": PublicationGuard::VERSION,
        "kind": PublicationGuard::KIND,
        "runId": boundary.target.run_id,
        "destinationId": boundary.target.destination_id,
        "expectedRevision": entry.consumed_version(),
        "attemptId": boundary.attempt_id,
        "generationId": boundary.generation_id,
        "workflowRevision": boundary.workflow_revision,
    });
    if let Some(operation_id) = entry.operation_id() {
        guard["operationId"] = operation_id.into();
    }
    guard["correlation"] = to_value(&entry.correlation());
    guard
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Shared,
    Legacy,
    Declaration,
}

/// What a guard says, whichever version wrote it.
struct Guard {
    operation_id: Option<String>,
    correlation_id: String,
    revision: i64,
}

impl Guard {
    /// Whether it was written for this entry's publication.
    fn is_of(&self, correlation: &EventJournalCorrelation, operation_id: Option<&str>) -> bool {
        self.correlation_id == correlation.id
            && self.revision == correlation.revision
            && self.operation_id.as_deref() == operation_id
    }
}

pub(super) struct Guards<'a> {
    pub execution: &'a dyn ExecutionStore,
}

impl Guards<'_> {
    async fn load(
        &self,
        address: &str,
        boundary: &RevisionBoundary,
        expected_revision: &str,
        format: Format,
    ) -> Result<Option<Guard>> {
        let Some(value) = self.execution.get_generation(address).await? else {
            return Ok(None);
        };
        if format != Format::Legacy
            && let Ok(modern) = PUBLICATION_GUARD_SCHEMA.read::<PublicationGuard>(&value)
        {
            if modern.run_id != boundary.target.run_id
                || modern.destination_id != boundary.target.destination_id
                || modern.expected_revision != expected_revision
                || modern.attempt_id != boundary.attempt_id
                || modern.generation_id != boundary.generation_id
                || modern.workflow_revision != boundary.workflow_revision
            {
                return Err(unavailable());
            }
            return Ok(Some(Guard {
                operation_id: modern.operation_id,
                correlation_id: modern.correlation.id,
                revision: modern.correlation.revision,
            }));
        }
        match LEGACY_PUBLICATION_GUARD_SCHEMA.read::<LegacyPublicationGuard>(&value) {
            Ok(legacy) if format != Format::Shared && legacy.run_id == boundary.target.run_id => Ok(Some(Guard {
                operation_id: legacy.operation_id,
                correlation_id: legacy.correlation.id,
                revision: legacy.correlation.revision,
            })),
            _ => Err(unavailable()),
        }
    }

    /// The guards over one version of a boundary. The legacy addresses cover evidence that the unpublished
    /// first version of this format wrote; they are not a second index or a claim about deployed migration
    /// history.
    async fn of_version(&self, frontier: &Frontier<'_>) -> Result<Vec<Guard>> {
        let (boundary, version) = (frontier.boundary, frontier.version);
        let target = &boundary.target;
        let (run_id, destination_id) = (target.run_id.as_str(), target.destination_id.as_str());
        let mut addresses = vec![
            (version_address(run_id, destination_id, version), Format::Shared),
            (address(&[run_id, "commit", destination_id, version]), Format::Legacy),
        ];
        if let Some(revision_id) = frontier.revision_id {
            addresses.push((address(&[run_id, "transition", revision_id, version]), Format::Legacy));
        }
        let mut guards = Vec::new();
        for (address, format) in addresses {
            guards.extend(self.load(&address, boundary, version, format).await?);
        }
        Ok(guards)
    }

    /// Every guard has the marker it was written for.
    pub async fn validate(&self, run_id: &str, entries: &[RevisionJournalEntry]) -> Result<()> {
        let mut frontiers: IndexMap<&str, Frontier<'_>> = IndexMap::new();
        for entry in entries {
            if let RevisionJournalEntry::Boundary { boundary } = entry {
                let version = boundary.target.expected_revision.as_str();
                let address = guard_address(run_id, entry);
                let guard = self.load(&address, boundary, version, Format::Declaration).await?;
                if let Some(guard) = guard
                    && !guard.is_of(&entry.correlation(), None)
                {
                    return Err(publication_uncertain(entry, guard.operation_id.as_deref()));
                }
                let frontier = Frontier {
                    boundary,
                    version,
                    revision_id: None,
                    latest: entry,
                };
                frontiers.insert(&boundary.target.destination_id, frontier);
                continue;
            }
            let Some(receipt) = entry.record().map(|record| &record.receipt) else {
                continue;
            };
            let frontier = frontiers
                .get_mut(entry.destination_id())
                .filter(|frontier| frontier.version == entry.consumed_version())
                .filter(|frontier| receipt.expected_revision != frontier.version)
                .ok_or_else(unavailable)?;
            for guard in self.of_version(frontier).await? {
                if !guard.is_of(&entry.correlation(), entry.operation_id()) {
                    return Err(publication_uncertain(entry, guard.operation_id.as_deref()));
                }
            }
            frontier.version = &receipt.expected_revision;
            frontier.revision_id = Some(&receipt.revision_id);
            frontier.latest = entry;
        }
        // A guard at the currently projected version has no matching advance marker. Refuse the whole
        // transaction before reads can advertise replacement, or a new revision ID can launder a
        // possibly-sent attempt into another claim.
        for frontier in frontiers.values() {
            if let Some(guard) = self.of_version(frontier).await?.first() {
                return Err(publication_uncertain(frontier.latest, guard.operation_id.as_deref()));
            }
        }
        Ok(())
    }

    /// Refuses to publish an entry whose publication was begun before.
    pub async fn refuse_begun(
        &self,
        address: &str,
        entry: &RevisionJournalEntry,
        boundary: &RevisionBoundary,
    ) -> Result<()> {
        if !matches!(entry, RevisionJournalEntry::Boundary { .. }) {
            let begun = self
                .load(address, boundary, entry.consumed_version(), Format::Shared)
                .await?;
            return match begun {
                Some(guard) => Err(publication_uncertain(entry, guard.operation_id.as_deref())),
                None => Ok(()),
            };
        }
        // A missing declaration marker means its original random destination and attempt cannot be
        // reconstructed. Validate the surviving evidence, then refuse rather than comparing it against
        // the new IDs this attempted declaration allocated.
        let Some(value) = self.execution.get_generation(address).await? else {
            return Ok(());
        };
        let modern = PUBLICATION_GUARD_SCHEMA.read::<PublicationGuard>(&value);
        let (run_id, operation_id) = match modern {
            Ok(guard) => (guard.run_id, guard.operation_id),
            Err(_) => {
                let legacy = LEGACY_PUBLICATION_GUARD_SCHEMA.read::<LegacyPublicationGuard>(&value);
                let legacy = legacy.map_err(|_| unavailable())?;
                (legacy.run_id, legacy.operation_id)
            }
        };
        if run_id != boundary.target.run_id {
            return Err(unavailable());
        }
        Err(publication_uncertain(entry, operation_id.as_deref()))
    }
}

/// Where the journal of one boundary stands.
struct Frontier<'a> {
    boundary: &'a RevisionBoundary,
    version: &'a str,
    revision_id: Option<&'a str>,
    latest: &'a RevisionJournalEntry,
}
