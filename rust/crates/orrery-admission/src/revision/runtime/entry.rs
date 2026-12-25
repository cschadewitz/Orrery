//! One entry of the protected revision journal: its public marker, its correlation, and how it is read
//! back from the event that carries it.

use orrery_base::{Json, OrreryError, Result};
use orrery_js::json::{self, to_value};
use orrery_model::generated::events_events::{
    EventJournalCorrelation, EventJournalCorrelationKind, RevisionRecorded, RevisionRecordedDecision,
    RevisionRecordedState,
};
use orrery_model::revision_input::RevisionState;
use orrery_model::{OrreryEvent, OrreryEventPayload};
use orrery_store::unavailable;
use orrery_sys::crypto::sha256_hex;

use crate::generated::revision_runtime::ENVELOPE_SCHEMA;
use crate::revision::input::{RevisionRecord, revision_canonical};
use crate::revision::journal::RevisionJournalEntry;

/// The version of the envelope that keeps an entry in its event.
const ENVELOPE_VERSION: i64 = 1;

impl RevisionJournalEntry {
    pub(super) fn record(&self) -> Option<&RevisionRecord> {
        match self {
            RevisionJournalEntry::Boundary { .. } => None,
            RevisionJournalEntry::Commit { change } => Some(&change.record),
            RevisionJournalEntry::Transition { record, .. } => Some(record),
        }
    }

    pub(super) fn run_id(&self) -> &str {
        match self {
            RevisionJournalEntry::Boundary { boundary } => &boundary.target.run_id,
            RevisionJournalEntry::Commit { change } => &change.record.receipt.target.run_id,
            RevisionJournalEntry::Transition { record, .. } => &record.receipt.target.run_id,
        }
    }

    pub(super) fn destination_id(&self) -> &str {
        match self {
            RevisionJournalEntry::Boundary { boundary } => &boundary.target.destination_id,
            RevisionJournalEntry::Commit { change } => &change.record.receipt.target.destination_id,
            RevisionJournalEntry::Transition { record, .. } => &record.receipt.target.destination_id,
        }
    }

    /// The version of the boundary this entry declares or moves on from.
    pub(super) fn consumed_version(&self) -> &str {
        match self {
            RevisionJournalEntry::Boundary { boundary } => &boundary.target.expected_revision,
            RevisionJournalEntry::Commit { change } => &change.record.receipt.target.expected_revision,
            RevisionJournalEntry::Transition { expected_revision, .. } => expected_revision,
        }
    }

    /// The operation whose record this entry carries.
    pub(super) fn operation_id(&self) -> Option<&str> {
        self.record().map(|record| record.provenance.operation_id.as_str())
    }

    pub(super) fn correlation(&self) -> EventJournalCorrelation {
        let parts = match self {
            RevisionJournalEntry::Boundary { boundary } => vec!["boundary", &boundary.target.destination_id],
            RevisionJournalEntry::Commit { change } => vec!["commit", &change.operation_id],
            RevisionJournalEntry::Transition {
                record,
                expected_revision,
            } => vec!["transition", &record.receipt.revision_id, expected_revision],
        };
        EventJournalCorrelation {
            kind: EventJournalCorrelationKind::Revision,
            id: digest(&parts),
            revision: 0,
        }
    }

    /// What the public event says of this entry.
    pub(super) fn marker(&self) -> RevisionRecorded {
        let mut marker = RevisionRecorded::new(self.destination_id().to_owned());
        if let Some(record) = self.record() {
            marker.revision_id = Some(record.receipt.revision_id.clone());
            marker.state = Some(match record.receipt.state {
                RevisionState::Pending => RevisionRecordedState::Pending,
                RevisionState::Delivered => RevisionRecordedState::Delivered,
                RevisionState::Rejected => RevisionRecordedState::Rejected,
                RevisionState::Superseded => RevisionRecordedState::Superseded,
            });
        }
        if let RevisionJournalEntry::Commit { change } = self {
            marker.decision = change.decision.as_ref().map(|decision| RevisionRecordedDecision {
                request_id: decision.request_id.clone(),
                step_run_id: decision.step_run_id.clone(),
                answer: decision.answer.clone(),
                actor: decision.actor.clone(),
            });
        }
        marker
    }

    /// The marker with the entry itself: what the execution store keeps, and what the interpreter's own
    /// projection sees.
    pub(super) fn payload(&self) -> RevisionRecorded {
        let envelope = orrery_base::json!({ "version": ENVELOPE_VERSION, "entry": to_value(self) });
        RevisionRecorded {
            entry: envelope.as_object().map(|fields| fields.clone().into_iter().collect()),
            ..self.marker()
        }
    }
}

/// `createHash("sha256").update(JSON.stringify(parts)).digest("hex")`
pub(super) fn digest(parts: &[&str]) -> String {
    sha256_hex(json::stringify(&to_value(&parts)).as_bytes())
}

/// The entry of an event of the execution log. A record that does not match its public marker, or that no
/// such journal writes, is unavailable rather than half believed.
pub(super) fn decode(event: &OrreryEvent) -> Result<RevisionJournalEntry> {
    decoded(event).ok_or_else(unavailable)
}

fn decoded(event: &OrreryEvent) -> Option<RevisionJournalEntry> {
    let OrreryEventPayload::RevisionRecorded(recorded) = &event.payload else {
        return None;
    };
    event
        .execution_payload_ref
        .as_ref()
        .filter(|reference| !reference.is_empty())?;
    let envelope = Json::Object(recorded.entry.clone()?.into_iter().collect());
    let mut envelope = ENVELOPE_SCHEMA.safe_parse(&envelope).ok()?;
    let entry: RevisionJournalEntry = json::from_value(envelope.get_mut("entry")?.take()).ok()?;
    let public = RevisionRecorded {
        entry: None,
        ..recorded.clone()
    };
    if entry.run_id() != event.run_id
        || event.journal.as_ref() != Some(&entry.correlation())
        || public != entry.marker()
    {
        return None;
    }
    // Reject pathological nested value payloads rather than letting a private authenticated record
    // silently become a more permissive runtime command.
    if let Some(record) = entry.record() {
        revision_canonical(&to_value(&record.payload)).ok()?;
    }
    Some(entry)
}

/// An entry whose publication was begun and whose public marker is not there.
pub(super) fn publication_uncertain(entry: &RevisionJournalEntry, operation_id: Option<&str>) -> OrreryError {
    let mut details = orrery_base::json!({ "reason": "revision-publication-uncertain" });
    let operation = operation_id.or_else(|| entry.operation_id());
    if let Some(operation) = operation.filter(|operation| !operation.is_empty()) {
        details["operationId"] = operation.into();
    }
    OrreryError::new(
        orrery_base::ErrorCode::RunState,
        "Revision publication is uncertain; its authoritative marker is unavailable",
    )
    .with_details(details)
}
