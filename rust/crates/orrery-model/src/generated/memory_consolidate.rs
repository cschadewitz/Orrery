//! Generated from packages/core/src/memory/consolidate.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::model_memory::MemoryKind;

/// The event types consolidation reads. Everything else (transcripts, tool output) is left out.
pub const MEMORY_EVIDENCE_TYPES: &[&str] = &[
    "human.requested",
    "human.answered",
    "step.effect.reviewed",
    "agent.memory.marked",
    "step.failed",
    "decision.resolved",
    "artifact.rejected",
    "plan.signals.rejected",
];

/// The longest text one item of evidence keeps.
pub const MEMORY_EVIDENCE_ITEM_CHARS: i64 = 1_000;

/// The default and largest amount of evidence one consolidation is shown, in characters.
pub const MEMORY_EVIDENCE_CHARS: i64 = 24_000;

pub const MEMORY_EVIDENCE_MAX_CHARS: i64 = 100_000;

/// The most candidates one consolidation may answer; the rest are dropped.
pub const MEMORY_CONSOLIDATION_MAX_CANDIDATES: i64 = 20;

/// One event a candidate cites, as it claims it: its id, its kind, and optionally a verbatim quote.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsolidationCitation {
    pub event: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
}

impl ConsolidationCitation {
    /// The fields without a default. The others have theirs.
    pub fn new(event: String, kind: String) -> Self {
        Self {
            event,
            kind,
            quote: None,
        }
    }
}

/// What a consolidator answers for one candidate: `add` a new note; `update` an existing note it
/// refines, or `supersede` one the record contradicts (each a proposed replacement for `entry`);
/// or `confirm` that an existing note still holds. Nothing worth keeping is no candidate at all.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum ConsolidationCandidate {
    Add(ConsolidationCandidateAdd),
    Update(ConsolidationCandidateUpdate),
    Supersede(ConsolidationCandidateSupersede),
    Confirm(ConsolidationCandidateConfirm),
}

impl<'de> Deserialize<'de> for ConsolidationCandidate {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("action").and_then(Value::as_str) {
            Some("add") => types::read(value).map(Self::Add),
            Some("update") => types::read(value).map(Self::Update),
            Some("supersede") => types::read(value).map(Self::Supersede),
            Some("confirm") => types::read(value).map(Self::Confirm),
            _ => Err(types::unknown_tag("ConsolidationCandidate", "action", &value)),
        }
    }
}

impl ConsolidationCandidate {
    pub fn action(&self) -> &'static str {
        match self {
            Self::Add(_) => "add",
            Self::Update(_) => "update",
            Self::Supersede(_) => "supersede",
            Self::Confirm(_) => "confirm",
        }
    }

    pub fn citations(&self) -> &Vec<ConsolidationCitation> {
        match self {
            Self::Add(inner) => &inner.citations,
            Self::Update(inner) => &inner.citations,
            Self::Supersede(inner) => &inner.citations,
            Self::Confirm(inner) => &inner.citations,
        }
    }
}

impl From<ConsolidationCandidateAdd> for ConsolidationCandidate {
    fn from(value: ConsolidationCandidateAdd) -> Self {
        Self::Add(value)
    }
}

impl From<ConsolidationCandidateUpdate> for ConsolidationCandidate {
    fn from(value: ConsolidationCandidateUpdate) -> Self {
        Self::Update(value)
    }
}

impl From<ConsolidationCandidateSupersede> for ConsolidationCandidate {
    fn from(value: ConsolidationCandidateSupersede) -> Self {
        Self::Supersede(value)
    }
}

impl From<ConsolidationCandidateConfirm> for ConsolidationCandidate {
    fn from(value: ConsolidationCandidateConfirm) -> Self {
        Self::Confirm(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ConsolidationCandidateAdd {
    pub kind: MemoryKind,
    pub text: String,
    pub why: Option<String>,
    pub topic: Option<String>,
    pub citations: Vec<ConsolidationCitation>,
}

impl Serialize for ConsolidationCandidateAdd {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("action", "add")?;
        map.serialize_entry("kind", &self.kind)?;
        map.serialize_entry("text", &self.text)?;
        if let Some(value) = &self.why {
            map.serialize_entry("why", value)?;
        }
        if let Some(value) = &self.topic {
            map.serialize_entry("topic", value)?;
        }
        map.serialize_entry("citations", &self.citations)?;
        map.end()
    }
}

impl ConsolidationCandidateAdd {
    pub const ACTION: &'static str = "add";
}

impl ConsolidationCandidateAdd {
    /// The fields without a default. The others have theirs.
    pub fn new(kind: MemoryKind, text: String, citations: Vec<ConsolidationCitation>) -> Self {
        Self {
            kind,
            text,
            why: None,
            topic: None,
            citations,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ConsolidationCandidateUpdate {
    pub entry: String,
    pub kind: MemoryKind,
    pub text: String,
    pub why: Option<String>,
    pub topic: Option<String>,
    pub citations: Vec<ConsolidationCitation>,
}

impl Serialize for ConsolidationCandidateUpdate {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("action", "update")?;
        map.serialize_entry("entry", &self.entry)?;
        map.serialize_entry("kind", &self.kind)?;
        map.serialize_entry("text", &self.text)?;
        if let Some(value) = &self.why {
            map.serialize_entry("why", value)?;
        }
        if let Some(value) = &self.topic {
            map.serialize_entry("topic", value)?;
        }
        map.serialize_entry("citations", &self.citations)?;
        map.end()
    }
}

impl ConsolidationCandidateUpdate {
    pub const ACTION: &'static str = "update";
}

impl ConsolidationCandidateUpdate {
    /// The fields without a default. The others have theirs.
    pub fn new(entry: String, kind: MemoryKind, text: String, citations: Vec<ConsolidationCitation>) -> Self {
        Self {
            entry,
            kind,
            text,
            why: None,
            topic: None,
            citations,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ConsolidationCandidateSupersede {
    pub entry: String,
    pub kind: MemoryKind,
    pub text: String,
    pub why: Option<String>,
    pub topic: Option<String>,
    pub citations: Vec<ConsolidationCitation>,
}

impl Serialize for ConsolidationCandidateSupersede {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("action", "supersede")?;
        map.serialize_entry("entry", &self.entry)?;
        map.serialize_entry("kind", &self.kind)?;
        map.serialize_entry("text", &self.text)?;
        if let Some(value) = &self.why {
            map.serialize_entry("why", value)?;
        }
        if let Some(value) = &self.topic {
            map.serialize_entry("topic", value)?;
        }
        map.serialize_entry("citations", &self.citations)?;
        map.end()
    }
}

impl ConsolidationCandidateSupersede {
    pub const ACTION: &'static str = "supersede";
}

impl ConsolidationCandidateSupersede {
    /// The fields without a default. The others have theirs.
    pub fn new(entry: String, kind: MemoryKind, text: String, citations: Vec<ConsolidationCitation>) -> Self {
        Self {
            entry,
            kind,
            text,
            why: None,
            topic: None,
            citations,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ConsolidationCandidateConfirm {
    pub entry: String,
    pub citations: Vec<ConsolidationCitation>,
}

impl Serialize for ConsolidationCandidateConfirm {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("action", "confirm")?;
        map.serialize_entry("entry", &self.entry)?;
        map.serialize_entry("citations", &self.citations)?;
        map.end()
    }
}

impl ConsolidationCandidateConfirm {
    pub const ACTION: &'static str = "confirm";
}

/// `ConsolidationCitationSchema`
pub static CONSOLIDATION_CITATION_SCHEMA: Schema = Schema::at(&super::GRAPH, 2353);
/// `citations`
pub static CITATIONS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2354);
/// `ConsolidationCandidateSchema`
pub static CONSOLIDATION_CANDIDATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2365);
orrery_schema::parsed!(ConsolidationCitation, CONSOLIDATION_CITATION_SCHEMA);
orrery_schema::parsed!(ConsolidationCandidate, CONSOLIDATION_CANDIDATE_SCHEMA);
