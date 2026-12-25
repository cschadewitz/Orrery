//! Generated from packages/engine/src/triggers/publish/evidence.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::triggers_address_feedback_candidate::FeedbackVerifyInputs;
use orrery_model::generated::model_feedback_triggers::FeedbackEventKind;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub batch_id: String,
    pub head_sha: String,
    pub items: Vec<ReportItems>,
    /// One entry per verify vector that ran, in vector order: the receipt artifact it names.
    pub verify: Vec<ReportVerify>,
    pub verify_passed: bool,
}

impl Serialize for Report {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("batchId", &self.batch_id)?;
        map.serialize_entry("headSha", &self.head_sha)?;
        map.serialize_entry("items", &self.items)?;
        map.serialize_entry("verify", &self.verify)?;
        map.serialize_entry("verifyPassed", &self.verify_passed)?;
        map.end()
    }
}

impl Report {
    pub const V: i64 = 1;
}

/// A verify receipt's data (`FeedbackVerifyCheck` in `address-feedback-candidate.ts`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyCheck {
    pub argv: Vec<String>,
    pub tree: String,
    pub tree_after: Option<String>,
    pub exit_code: i64,
    /// Absent on the earlier receipt shape; `provisional` or absent is not bound.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assurance: Option<VerifyCheckAssurance>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inputs: Option<FeedbackVerifyInputs>,
}

impl VerifyCheck {
    /// The fields without a default. The others have theirs.
    pub fn new(argv: Vec<String>, tree: String, exit_code: i64) -> Self {
        Self {
            argv,
            tree,
            tree_after: None,
            exit_code,
            assurance: None,
            inputs: None,
        }
    }
}

/// `v: 2` (B10): marked `provisional` or `input-bound` (#2150). `v: 1`: the earlier shape, unmarked, not bound.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Candidate {
    V1(CandidateV1),
    V2(CandidateV2),
}

impl<'de> Deserialize<'de> for Candidate {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("v").and_then(Value::as_i64) {
            Some(1) => types::read(value).map(Self::V1),
            Some(2) => types::read(value).map(Self::V2),
            _ => Err(types::unknown_tag("Candidate", "v", &value)),
        }
    }
}

impl Candidate {
    pub fn batch_id(&self) -> &str {
        match self {
            Self::V1(inner) => &inner.batch_id,
            Self::V2(inner) => &inner.batch_id,
        }
    }

    pub fn run_id(&self) -> &str {
        match self {
            Self::V1(inner) => &inner.run_id,
            Self::V2(inner) => &inner.run_id,
        }
    }

    pub fn parent(&self) -> &str {
        match self {
            Self::V1(inner) => &inner.parent,
            Self::V2(inner) => &inner.parent,
        }
    }

    pub fn candidate(&self) -> Option<&str> {
        match self {
            Self::V1(inner) => inner.candidate.as_deref(),
            Self::V2(inner) => inner.candidate.as_deref(),
        }
    }

    pub fn reason(&self) -> Option<CandidateV1Reason> {
        match self {
            Self::V1(inner) => inner.reason,
            Self::V2(inner) => inner.reason,
        }
    }
}

impl From<CandidateV1> for Candidate {
    fn from(value: CandidateV1) -> Self {
        Self::V1(value)
    }
}

impl From<CandidateV2> for Candidate {
    fn from(value: CandidateV2) -> Self {
        Self::V2(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportItems {
    pub kind: FeedbackEventKind,
    pub native_id: i64,
    pub status: ReportItemsStatus,
    pub note: String,
}

orrery_schema::string_enum! {
    pub enum ReportItemsStatus {
        Addressed = "addressed",
        Unaddressed = "unaddressed",
        NeedsDecision = "needs-decision",
    }
}

/// One entry per verify vector that ran, in vector order: the receipt artifact it names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportVerify {
    pub index: i64,
    pub artifact_id: String,
    pub name: String,
    pub exit_code: i64,
}

orrery_schema::string_enum! {
    /// Absent on the earlier receipt shape; `provisional` or absent is not bound.
    pub enum VerifyCheckAssurance {
        Provisional = "provisional",
        InputBound = "input-bound",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateV1 {
    pub batch_id: String,
    pub run_id: String,
    pub parent: String,
    pub candidate: Option<String>,
    pub reason: Option<CandidateV1Reason>,
}

impl Serialize for CandidateV1 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("batchId", &self.batch_id)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("parent", &self.parent)?;
        map.serialize_entry("candidate", &self.candidate)?;
        if let Some(value) = &self.reason {
            map.serialize_entry("reason", value)?;
        }
        map.end()
    }
}

impl CandidateV1 {
    pub const V: i64 = 1;
}

impl CandidateV1 {
    /// The fields without a default. The others have theirs.
    pub fn new(batch_id: String, run_id: String, parent: String) -> Self {
        Self {
            batch_id,
            run_id,
            parent,
            candidate: None,
            reason: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum CandidateV1Reason {
        NoCandidate = "no-candidate",
        VerifyFailed = "verify-failed",
        CandidateMismatch = "candidate-mismatch",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateV2 {
    pub batch_id: String,
    pub run_id: String,
    pub parent: String,
    pub candidate: Option<String>,
    pub reason: Option<CandidateV1Reason>,
    pub tree: Option<String>,
    pub assurance: CandidateV2Assurance,
}

impl Serialize for CandidateV2 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &2)?;
        map.serialize_entry("batchId", &self.batch_id)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("parent", &self.parent)?;
        map.serialize_entry("candidate", &self.candidate)?;
        if let Some(value) = &self.reason {
            map.serialize_entry("reason", value)?;
        }
        if let Some(value) = &self.tree {
            map.serialize_entry("tree", value)?;
        }
        map.serialize_entry("assurance", &self.assurance)?;
        map.end()
    }
}

impl CandidateV2 {
    pub const V: i64 = 2;
}

impl CandidateV2 {
    /// The fields without a default. The others have theirs.
    pub fn new(batch_id: String, run_id: String, parent: String, assurance: CandidateV2Assurance) -> Self {
        Self {
            batch_id,
            run_id,
            parent,
            candidate: None,
            reason: None,
            tree: None,
            assurance,
        }
    }
}

orrery_schema::string_enum! {
    pub enum CandidateV2Assurance {
        Provisional = "provisional",
        InputBound = "input-bound",
    }
}

/// `ObjectId`
pub static OBJECT_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 37);
/// `ReportSchema`
pub static REPORT_SCHEMA: Schema = Schema::at(&super::GRAPH, 45);
/// `VerifyCheckSchema`
pub static VERIFY_CHECK_SCHEMA: Schema = Schema::at(&super::GRAPH, 51);
/// `CandidateSchema`
pub static CANDIDATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 58);
orrery_schema::parsed!(Report, REPORT_SCHEMA);
orrery_schema::parsed!(VerifyCheck, VERIFY_CHECK_SCHEMA);
orrery_schema::parsed!(Candidate, CANDIDATE_SCHEMA);
