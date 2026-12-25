//! Generated from packages/engine/src/revision-runtime.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use orrery_model::generated::model_revision_input::RevisionCapability;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Actor {
    pub principal_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
}

impl Actor {
    /// The fields without a default. The others have theirs.
    pub fn new(principal_id: String) -> Self {
        Self {
            principal_id,
            credential_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Target {
    pub run_id: String,
    pub step_run_id: String,
    pub request_id: String,
    pub destination_id: String,
    pub expected_revision: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    pub revision_id: String,
    pub target: Target,
    pub state: ReceiptState,
    pub attempt_id: String,
    pub current_revision_id: String,
    pub expected_revision: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub receipt: Receipt,
    pub payload: RecordPayload,
    pub capability: RevisionCapability,
    pub provenance: RecordProvenance,
    pub delivery: RecordDelivery,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supersedes_revision_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handoff_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
}

impl Record {
    /// The fields without a default. The others have theirs.
    pub fn new(
        receipt: Receipt,
        payload: RecordPayload,
        capability: RevisionCapability,
        provenance: RecordProvenance,
        delivery: RecordDelivery,
    ) -> Self {
        Self {
            receipt,
            payload,
            capability,
            provenance,
            delivery,
            supersedes_revision_id: None,
            handoff_id: None,
            prompt: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Boundary {
    pub target: Target,
    pub capability: RevisionCapability,
    pub destination_description: String,
    pub attempt_id: String,
    pub generation_id: String,
    pub workflow_revision: String,
    pub status: BoundaryStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_revision_id: Option<String>,
}

impl Boundary {
    /// The fields without a default. The others have theirs.
    pub fn new(
        target: Target,
        capability: RevisionCapability,
        destination_description: String,
        attempt_id: String,
        generation_id: String,
        workflow_revision: String,
        status: BoundaryStatus,
    ) -> Self {
        Self {
            target,
            capability,
            destination_description,
            attempt_id,
            generation_id,
            workflow_revision,
            status,
            current_revision_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Entry {
    Boundary(EntryBoundary),
    Commit(EntryCommit),
    Transition(EntryTransition),
}

impl<'de> Deserialize<'de> for Entry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("boundary") => types::read(value).map(Self::Boundary),
            Some("commit") => types::read(value).map(Self::Commit),
            Some("transition") => types::read(value).map(Self::Transition),
            _ => Err(types::unknown_tag("Entry", "kind", &value)),
        }
    }
}

impl Entry {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Boundary(_) => "boundary",
            Self::Commit(_) => "commit",
            Self::Transition(_) => "transition",
        }
    }
}

impl From<EntryBoundary> for Entry {
    fn from(value: EntryBoundary) -> Self {
        Self::Boundary(value)
    }
}

impl From<EntryCommit> for Entry {
    fn from(value: EntryCommit) -> Self {
        Self::Commit(value)
    }
}

impl From<EntryTransition> for Entry {
    fn from(value: EntryTransition) -> Self {
        Self::Transition(value)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Envelope {
    pub entry: Entry,
}

impl Serialize for Envelope {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("entry", &self.entry)?;
        map.end()
    }
}

impl Envelope {
    pub const VERSION: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyPublicationGuard {
    pub run_id: String,
    pub operation_id: Option<String>,
    pub correlation: LegacyPublicationGuardCorrelation,
}

impl Serialize for LegacyPublicationGuard {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("kind", "revision-publication-guard")?;
        map.serialize_entry("runId", &self.run_id)?;
        if let Some(value) = &self.operation_id {
            map.serialize_entry("operationId", value)?;
        }
        map.serialize_entry("correlation", &self.correlation)?;
        map.end()
    }
}

impl LegacyPublicationGuard {
    pub const VERSION: i64 = 1;
    pub const KIND: &'static str = "revision-publication-guard";
}

impl LegacyPublicationGuard {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String, correlation: LegacyPublicationGuardCorrelation) -> Self {
        Self {
            run_id,
            operation_id: None,
            correlation,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicationGuard {
    pub run_id: String,
    pub operation_id: Option<String>,
    pub correlation: LegacyPublicationGuardCorrelation,
    pub destination_id: String,
    pub expected_revision: String,
    pub attempt_id: String,
    pub generation_id: String,
    pub workflow_revision: String,
}

impl Serialize for PublicationGuard {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &2)?;
        map.serialize_entry("kind", "revision-publication-guard")?;
        map.serialize_entry("runId", &self.run_id)?;
        if let Some(value) = &self.operation_id {
            map.serialize_entry("operationId", value)?;
        }
        map.serialize_entry("correlation", &self.correlation)?;
        map.serialize_entry("destinationId", &self.destination_id)?;
        map.serialize_entry("expectedRevision", &self.expected_revision)?;
        map.serialize_entry("attemptId", &self.attempt_id)?;
        map.serialize_entry("generationId", &self.generation_id)?;
        map.serialize_entry("workflowRevision", &self.workflow_revision)?;
        map.end()
    }
}

impl PublicationGuard {
    pub const VERSION: i64 = 2;
    pub const KIND: &'static str = "revision-publication-guard";
}

impl PublicationGuard {
    /// The fields without a default. The others have theirs.
    pub fn new(
        run_id: String,
        correlation: LegacyPublicationGuardCorrelation,
        destination_id: String,
        expected_revision: String,
        attempt_id: String,
        generation_id: String,
        workflow_revision: String,
    ) -> Self {
        Self {
            run_id,
            operation_id: None,
            correlation,
            destination_id,
            expected_revision,
            attempt_id,
            generation_id,
            workflow_revision,
        }
    }
}

orrery_schema::string_enum! {
    pub enum ReceiptState {
        Pending = "pending",
        Delivered = "delivered",
        Rejected = "rejected",
        Superseded = "superseded",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum RecordPayload {
    Text(RecordPayloadText),
    Values(RecordPayloadValues),
}

impl<'de> Deserialize<'de> for RecordPayload {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("text") => types::read(value).map(Self::Text),
            Some("values") => types::read(value).map(Self::Values),
            _ => Err(types::unknown_tag("RecordPayload", "kind", &value)),
        }
    }
}

impl RecordPayload {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Text(_) => "text",
            Self::Values(_) => "values",
        }
    }
}

impl From<RecordPayloadText> for RecordPayload {
    fn from(value: RecordPayloadText) -> Self {
        Self::Text(value)
    }
}

impl From<RecordPayloadValues> for RecordPayload {
    fn from(value: RecordPayloadValues) -> Self {
        Self::Values(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct RecordPayloadText {
    pub text: String,
}

impl Serialize for RecordPayloadText {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "text")?;
        map.serialize_entry("text", &self.text)?;
        map.end()
    }
}

impl RecordPayloadText {
    pub const KIND: &'static str = "text";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct RecordPayloadValues {
    pub values: IndexMap<String, Value>,
}

impl Serialize for RecordPayloadValues {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "values")?;
        map.serialize_entry("values", &self.values)?;
        map.end()
    }
}

impl RecordPayloadValues {
    pub const KIND: &'static str = "values";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordProvenance {
    pub actor: Actor,
    pub workspace_id: String,
    pub operation_id: String,
    pub recorded_at: String,
}

impl Serialize for RecordProvenance {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("actor", &self.actor)?;
        map.serialize_entry("workspaceId", &self.workspace_id)?;
        map.serialize_entry("operationId", &self.operation_id)?;
        map.serialize_entry("source", "human-revision")?;
        map.serialize_entry("recordedAt", &self.recorded_at)?;
        map.end()
    }
}

impl RecordProvenance {
    pub const SOURCE: &'static str = "human-revision";
}

orrery_schema::string_enum! {
    pub enum RecordDelivery {
        Unclaimed = "unclaimed",
        Claimed = "claimed",
        Confirmed = "confirmed",
        Uncertain = "uncertain",
    }
}

orrery_schema::string_enum! {
    pub enum BoundaryStatus {
        Waiting = "waiting",
        Answered = "answered",
        Cancelled = "cancelled",
        Moved = "moved",
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct EntryBoundary {
    pub boundary: Boundary,
}

impl Serialize for EntryBoundary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "boundary")?;
        map.serialize_entry("boundary", &self.boundary)?;
        map.end()
    }
}

impl EntryBoundary {
    pub const KIND: &'static str = "boundary";
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct EntryCommit {
    pub change: EntryCommitChange,
}

impl Serialize for EntryCommit {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "commit")?;
        map.serialize_entry("change", &self.change)?;
        map.end()
    }
}

impl EntryCommit {
    pub const KIND: &'static str = "commit";
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryCommitChange {
    pub operation_id: String,
    pub record: Record,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supersedes_revision_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<EntryCommitChangeDecision>,
}

impl EntryCommitChange {
    /// The fields without a default. The others have theirs.
    pub fn new(operation_id: String, record: Record) -> Self {
        Self {
            operation_id,
            record,
            supersedes_revision_id: None,
            decision: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryCommitChangeDecision {
    pub request_id: String,
    pub step_run_id: String,
    pub answer: String,
    pub actor: Actor,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryTransition {
    pub record: Record,
    pub expected_revision: String,
}

impl Serialize for EntryTransition {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "transition")?;
        map.serialize_entry("record", &self.record)?;
        map.serialize_entry("expectedRevision", &self.expected_revision)?;
        map.end()
    }
}

impl EntryTransition {
    pub const KIND: &'static str = "transition";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LegacyPublicationGuardCorrelation {
    pub id: String,
    pub revision: i64,
}

impl Serialize for LegacyPublicationGuardCorrelation {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "revision")?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("revision", &self.revision)?;
        map.end()
    }
}

impl LegacyPublicationGuardCorrelation {
    pub const KIND: &'static str = "revision";
}

/// `id`
pub static ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 87);
/// `actor`
pub static ACTOR_SCHEMA: Schema = Schema::at(&super::GRAPH, 89);
/// `target`
pub static TARGET_SCHEMA: Schema = Schema::at(&super::GRAPH, 90);
/// `receipt`
pub static RECEIPT_SCHEMA: Schema = Schema::at(&super::GRAPH, 92);
/// `recordSchema`
pub static RECORD_SCHEMA: Schema = Schema::at(&super::GRAPH, 101);
/// `boundarySchema`
pub static BOUNDARY_SCHEMA: Schema = Schema::at(&super::GRAPH, 103);
/// `entrySchema`
pub static ENTRY_SCHEMA: Schema = Schema::at(&super::GRAPH, 113);
/// `envelopeSchema`
pub static ENVELOPE_SCHEMA: Schema = Schema::at(&super::GRAPH, 114);
/// `legacyPublicationGuardSchema`
pub static LEGACY_PUBLICATION_GUARD_SCHEMA: Schema = Schema::at(&super::GRAPH, 118);
/// `publicationGuardSchema`
pub static PUBLICATION_GUARD_SCHEMA: Schema = Schema::at(&super::GRAPH, 120);
orrery_schema::parsed!(Actor, ACTOR_SCHEMA);
orrery_schema::parsed!(Target, TARGET_SCHEMA);
orrery_schema::parsed!(Receipt, RECEIPT_SCHEMA);
orrery_schema::parsed!(Record, RECORD_SCHEMA);
orrery_schema::parsed!(Boundary, BOUNDARY_SCHEMA);
orrery_schema::parsed!(Entry, ENTRY_SCHEMA);
orrery_schema::parsed!(Envelope, ENVELOPE_SCHEMA);
orrery_schema::parsed!(LegacyPublicationGuard, LEGACY_PUBLICATION_GUARD_SCHEMA);
orrery_schema::parsed!(PublicationGuard, PUBLICATION_GUARD_SCHEMA);
