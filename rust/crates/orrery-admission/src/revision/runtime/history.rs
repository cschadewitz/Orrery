//! Validates that a revision journal is one that the service writes, entry after entry, before anything
//! projects it: semantic immutability as well as the envelope.

use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;
use orrery_base::{Json, Result};
use orrery_js::json;
use orrery_model::revision_input::{RevisionPayload, RevisionState};
use orrery_model::workflow_inputs::validate_workflow_inputs;
use orrery_model::{MutationActor, RevisionCapabilityPayload};
use orrery_store::unavailable;

use crate::revision::input::{
    BoundaryStatus, RevisionBoundary, RevisionCommit, RevisionHandoffState, RevisionRecord, payload_bytes,
    revision_canonical,
};
use crate::revision::journal::RevisionJournalEntry;

pub(super) fn validate_history<'a>(
    entries: impl IntoIterator<Item = &'a RevisionJournalEntry>,
    run_id: &str,
) -> Result<()> {
    let mut seen = Seen::default();
    for entry in entries {
        let follows = match entry {
            RevisionJournalEntry::Boundary { boundary } => seen.boundary(boundary, run_id),
            RevisionJournalEntry::Commit { change } => fits_capability(&change.record)? && seen.commit(change, run_id),
            RevisionJournalEntry::Transition {
                record,
                expected_revision,
            } => fits_capability(record)? && seen.transition(record, expected_revision, run_id),
        };
        if !follows {
            return Err(unavailable());
        }
    }
    Ok(())
}

/// Whether the payload is one that the boundary accepts.
fn fits_capability(record: &RevisionRecord) -> Result<bool> {
    let (max_bytes, schema) = match (&record.payload, &record.capability.payload) {
        (RevisionPayload::Text { .. }, RevisionCapabilityPayload::Text(accepts)) => (accepts.max_bytes, None),
        (RevisionPayload::Values { values }, RevisionCapabilityPayload::Values(accepts)) => {
            (accepts.max_bytes, Some((values, &accepts.input_schema)))
        }
        _ => return Ok(false),
    };
    if i64::try_from(payload_bytes(&record.payload)).map_or(true, |bytes| bytes > max_bytes) {
        return Ok(false);
    }
    let Some((values, schema)) = schema else {
        return Ok(true);
    };
    let checked = validate_workflow_inputs(&IndexMap::new(), Some(schema), values);
    if !checked.validation.ok {
        return Ok(false);
    }
    let resolved = revision_canonical(&Json::Object(checked.vars))?;
    let recorded = revision_canonical(&Json::Object(values.clone()))?;
    Ok(json::stringify(&resolved) == json::stringify(&recorded))
}

#[derive(Default)]
struct Seen {
    boundaries: HashMap<String, RevisionBoundary>,
    records: HashMap<String, RevisionRecord>,
    operations: HashSet<String>,
}

impl Seen {
    fn boundary(&mut self, boundary: &RevisionBoundary, run_id: &str) -> bool {
        let id = &boundary.target.destination_id;
        if boundary.target.run_id != run_id
            || boundary.status != BoundaryStatus::Waiting
            || boundary.current_revision_id.is_some()
            || self.boundaries.contains_key(id)
        {
            return false;
        }
        self.boundaries.insert(id.clone(), boundary.clone());
        true
    }

    /// The boundary of this record, when the record is of the same question and attempt.
    fn declared(&mut self, record: &RevisionRecord, run_id: &str) -> Option<&mut RevisionBoundary> {
        let receipt = &record.receipt;
        self.boundaries
            .get_mut(&receipt.target.destination_id)
            .filter(|boundary| {
                receipt.target.run_id == run_id
                    && receipt.attempt_id == boundary.attempt_id
                    && receipt.target.step_run_id == boundary.target.step_run_id
                    && receipt.target.request_id == boundary.target.request_id
                    && record.capability == boundary.capability
                    && receipt.current_revision_id == receipt.revision_id
            })
    }

    fn commit(&mut self, change: &RevisionCommit, run_id: &str) -> bool {
        let record = &change.record;
        let receipt = &record.receipt;
        let known = self.operations.contains(&change.operation_id) || self.records.contains_key(&receipt.revision_id);
        let Some(boundary) = self.declared(record, run_id) else {
            return false;
        };
        if known
            || record.provenance.operation_id != change.operation_id
            || receipt.target.expected_revision != boundary.target.expected_revision
            || record.delivery != RevisionHandoffState::Unclaimed
            || receipt.state != RevisionState::Pending
            || record.handoff_id.is_some()
            || record.prompt.is_some()
            || record.supersedes_revision_id != change.supersedes_revision_id
        {
            return false;
        }
        let before = boundary.current_revision_id.clone();
        if let Some(superseded) = &change.supersedes_revision_id {
            let Some(old) = self.records.get_mut(superseded) else {
                return false;
            };
            if before.as_ref() != Some(&old.receipt.revision_id)
                || old.delivery != RevisionHandoffState::Unclaimed
                || old.receipt.state != RevisionState::Pending
                || change.decision.is_some()
            {
                return false;
            }
            old.receipt.state = RevisionState::Superseded;
        } else if before.is_some() || !decides(change, &record.provenance.actor) {
            return false;
        }
        self.operations.insert(change.operation_id.clone());
        self.advance(record);
        true
    }

    fn transition(&mut self, record: &RevisionRecord, expected_revision: &str, run_id: &str) -> bool {
        let receipt = &record.receipt;
        let Some(boundary) = self.declared(record, run_id) else {
            return false;
        };
        let current = boundary.current_revision_id.as_ref() == Some(&receipt.revision_id);
        let Some(old) = self.records.get(&receipt.revision_id).filter(|_| current) else {
            return false;
        };
        if old.receipt.expected_revision != expected_revision
            || receipt.expected_revision == expected_revision
            || old.payload != record.payload
            || old.provenance != record.provenance
            || old.receipt.target != receipt.target
            || old.supersedes_revision_id != record.supersedes_revision_id
            || !moves(old, record)
        {
            return false;
        }
        self.advance(record);
        true
    }

    fn advance(&mut self, record: &RevisionRecord) {
        let receipt = &record.receipt;
        if let Some(boundary) = self.boundaries.get_mut(&receipt.target.destination_id) {
            boundary.current_revision_id = Some(receipt.revision_id.clone());
            boundary.target.expected_revision = receipt.expected_revision.clone();
        }
        self.records.insert(receipt.revision_id.clone(), record.clone());
    }
}

/// Whether a first correction answers its own gate with the revision action, in the same append.
fn decides(change: &RevisionCommit, actor: &MutationActor) -> bool {
    let target = &change.record.receipt.target;
    change.decision.as_ref().is_some_and(|decision| {
        decision.request_id == target.request_id
            && decision.step_run_id == target.step_run_id
            && decision.answer == change.record.capability.action_id
            && decision.actor == *actor
    })
}

/// Whether `record` is `old` claimed, settled or rejected: the only three moves there are.
fn moves(old: &RevisionRecord, record: &RevisionRecord) -> bool {
    let waited = old.delivery == RevisionHandoffState::Unclaimed && old.receipt.state == RevisionState::Pending;
    let state = record.receipt.state;
    match record.delivery {
        RevisionHandoffState::Claimed => {
            waited && state == RevisionState::Pending && record.handoff_id.is_some() && record.prompt.is_some()
        }
        RevisionHandoffState::Confirmed | RevisionHandoffState::Uncertain => {
            let settled = match record.delivery {
                RevisionHandoffState::Confirmed => RevisionState::Delivered,
                _ => RevisionState::Pending,
            };
            old.delivery == RevisionHandoffState::Claimed
                && state == settled
                && old.handoff_id == record.handoff_id
                && old.prompt == record.prompt
        }
        RevisionHandoffState::Unclaimed => {
            waited && state == RevisionState::Rejected && record.handoff_id.is_none() && record.prompt.is_none()
        }
    }
}
