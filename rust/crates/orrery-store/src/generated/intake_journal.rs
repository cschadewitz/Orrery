//! Generated from packages/store/src/intake-journal.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use orrery_model::generated::model_feedback_triggers::{
    FeedbackActor, FeedbackEventKind, FeedbackEventSource, FeedbackEventState, FeedbackEventSubject,
    FeedbackReasonCode, FeedbackReviewState,
};

/// One stored observation: the event envelope without `eventId`, `observationSeq` and `observedAt`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredObservation {
    pub source: FeedbackEventSource,
    pub subject: FeedbackEventSubject,
    pub kind: FeedbackEventKind,
    /// The provider's numeric id for the review or comment.
    pub native_id: i64,
    /// For a `review_comment`: the review it belongs to, which is its batch root.
    pub review_id: Option<i64>,
    /// For a `review`: its state when observed.
    pub review_state: Option<FeedbackReviewState>,
    pub actor: FeedbackActor,
    /// The pull request's head commit when observed. Evidence, not authority.
    pub head_sha: String,
    /// Over the canonical content (body, state, path and position for inline comments).
    pub content_digest: String,
    /// Where the protected payload is. Required while the event can still be dispatched.
    pub payload_ref: Option<String>,
    pub state: FeedbackEventState,
    pub reason: Option<FeedbackReasonCode>,
}

impl Serialize for StoredObservation {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "observation")?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("source", &self.source)?;
        map.serialize_entry("subject", &self.subject)?;
        map.serialize_entry("kind", &self.kind)?;
        map.serialize_entry("nativeId", &self.native_id)?;
        if let Some(value) = &self.review_id {
            map.serialize_entry("reviewId", value)?;
        }
        if let Some(value) = &self.review_state {
            map.serialize_entry("reviewState", value)?;
        }
        map.serialize_entry("actor", &self.actor)?;
        map.serialize_entry("headSha", &self.head_sha)?;
        map.serialize_entry("contentDigest", &self.content_digest)?;
        if let Some(value) = &self.payload_ref {
            map.serialize_entry("payloadRef", value)?;
        }
        map.serialize_entry("state", &self.state)?;
        if let Some(value) = &self.reason {
            map.serialize_entry("reason", value)?;
        }
        map.end()
    }
}

impl StoredObservation {
    pub const TYPE: &'static str = "observation";
    pub const V: i64 = 1;
}

impl StoredObservation {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        source: FeedbackEventSource,
        subject: FeedbackEventSubject,
        kind: FeedbackEventKind,
        native_id: i64,
        actor: FeedbackActor,
        head_sha: String,
        content_digest: String,
        state: FeedbackEventState,
    ) -> Self {
        Self {
            source,
            subject,
            kind,
            native_id,
            review_id: None,
            review_state: None,
            actor,
            head_sha,
            content_digest,
            payload_ref: None,
            state,
            reason: None,
        }
    }
}

/// The last complete scan of a source. Written only after every observation it covers, and only
/// when the scan it describes was complete; a partial scan writes none.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntakeCheckpoint {
    /// Gap-free from 1.
    pub generation: i64,
    pub repository_id: i64,
    pub binding_id: String,
    /// When the scan this checkpoint closes finished, by the writer's clock. Later scans that read the
    /// same write no checkpoint of their own, so this is not when the source was last scanned.
    pub completed_at: String,
    /// The open pull requests the scan read in full, with the head it saw on each.
    pub prs: Vec<IntakeCheckpointPrs>,
}

impl Serialize for IntakeCheckpoint {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("generation", &self.generation)?;
        map.serialize_entry("repositoryId", &self.repository_id)?;
        map.serialize_entry("bindingId", &self.binding_id)?;
        map.serialize_entry("completedAt", &self.completed_at)?;
        map.serialize_entry("prs", &self.prs)?;
        map.end()
    }
}

impl IntakeCheckpoint {
    pub const V: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct StoredCheckpoint {
    pub checkpoint: IntakeCheckpoint,
}

impl Serialize for StoredCheckpoint {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "checkpoint")?;
        map.serialize_entry("checkpoint", &self.checkpoint)?;
        map.end()
    }
}

impl StoredCheckpoint {
    pub const TYPE: &'static str = "checkpoint";
}

/// What existed when a binding was enrolled. Written once, after the `baseline` observations of
/// every pull request it names, and only when the scan read all of them in full.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntakeBaseline {
    pub repository_id: i64,
    pub binding_id: String,
    /// The highest pull request number of any state at enrollment; 0 when there was none.
    pub max_pr_number: i64,
    /// The open pull requests whose feedback was baselined, in full.
    pub pr_numbers: Vec<i64>,
    pub completed_at: String,
}

impl Serialize for IntakeBaseline {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("repositoryId", &self.repository_id)?;
        map.serialize_entry("bindingId", &self.binding_id)?;
        map.serialize_entry("maxPrNumber", &self.max_pr_number)?;
        map.serialize_entry("prNumbers", &self.pr_numbers)?;
        map.serialize_entry("completedAt", &self.completed_at)?;
        map.end()
    }
}

impl IntakeBaseline {
    pub const V: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct StoredBaseline {
    pub baseline: IntakeBaseline,
}

impl Serialize for StoredBaseline {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "baseline")?;
        map.serialize_entry("baseline", &self.baseline)?;
        map.end()
    }
}

impl StoredBaseline {
    pub const TYPE: &'static str = "baseline";
}

/// A pull request at or below the baseline's number, not in it, whose feedback was baselined when first read.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredAdoption {
    pub binding_id: String,
    pub pr_number: i64,
}

impl Serialize for StoredAdoption {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "adoption")?;
        map.serialize_entry("bindingId", &self.binding_id)?;
        map.serialize_entry("prNumber", &self.pr_number)?;
        map.end()
    }
}

impl StoredAdoption {
    pub const TYPE: &'static str = "adoption";
}

/// The inbox body: an observation, a checkpoint, a baseline or an adoption.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum IntakeRecord {
    Observation(StoredObservation),
    Checkpoint(StoredCheckpoint),
    Baseline(StoredBaseline),
    Adoption(StoredAdoption),
}

impl<'de> Deserialize<'de> for IntakeRecord {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("type").and_then(Value::as_str) {
            Some("observation") => types::read(value).map(Self::Observation),
            Some("checkpoint") => types::read(value).map(Self::Checkpoint),
            Some("baseline") => types::read(value).map(Self::Baseline),
            Some("adoption") => types::read(value).map(Self::Adoption),
            _ => Err(types::unknown_tag("IntakeRecord", "type", &value)),
        }
    }
}

impl IntakeRecord {
    pub fn r#type(&self) -> &'static str {
        match self {
            Self::Observation(_) => "observation",
            Self::Checkpoint(_) => "checkpoint",
            Self::Baseline(_) => "baseline",
            Self::Adoption(_) => "adoption",
        }
    }
}

impl From<StoredObservation> for IntakeRecord {
    fn from(value: StoredObservation) -> Self {
        Self::Observation(value)
    }
}

impl From<StoredCheckpoint> for IntakeRecord {
    fn from(value: StoredCheckpoint) -> Self {
        Self::Checkpoint(value)
    }
}

impl From<StoredBaseline> for IntakeRecord {
    fn from(value: StoredBaseline) -> Self {
        Self::Baseline(value)
    }
}

impl From<StoredAdoption> for IntakeRecord {
    fn from(value: StoredAdoption) -> Self {
        Self::Adoption(value)
    }
}

/// The open pull requests the scan read in full, with the head it saw on each.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntakeCheckpointPrs {
    pub number: i64,
    /// The pull request's head commit when observed. Evidence, not authority.
    pub head_sha: String,
}

/// `StoredObservationSchema`
pub static STORED_OBSERVATION_SCHEMA: Schema = Schema::at(&super::GRAPH, 140);
/// `IntakeCheckpointSchema`
pub static INTAKE_CHECKPOINT_SCHEMA: Schema = Schema::at(&super::GRAPH, 145);
/// `StoredCheckpointSchema`
pub static STORED_CHECKPOINT_SCHEMA: Schema = Schema::at(&super::GRAPH, 147);
/// `IntakeBaselineSchema`
pub static INTAKE_BASELINE_SCHEMA: Schema = Schema::at(&super::GRAPH, 149);
/// `StoredBaselineSchema`
pub static STORED_BASELINE_SCHEMA: Schema = Schema::at(&super::GRAPH, 151);
/// `StoredAdoptionSchema`
pub static STORED_ADOPTION_SCHEMA: Schema = Schema::at(&super::GRAPH, 153);
/// `IntakeRecordSchema`
pub static INTAKE_RECORD_SCHEMA: Schema = Schema::at(&super::GRAPH, 154);
orrery_schema::parsed!(StoredObservation, STORED_OBSERVATION_SCHEMA);
orrery_schema::parsed!(IntakeCheckpoint, INTAKE_CHECKPOINT_SCHEMA);
orrery_schema::parsed!(StoredCheckpoint, STORED_CHECKPOINT_SCHEMA);
orrery_schema::parsed!(IntakeBaseline, INTAKE_BASELINE_SCHEMA);
orrery_schema::parsed!(StoredBaseline, STORED_BASELINE_SCHEMA);
orrery_schema::parsed!(StoredAdoption, STORED_ADOPTION_SCHEMA);
orrery_schema::parsed!(IntakeRecord, INTAKE_RECORD_SCHEMA);
