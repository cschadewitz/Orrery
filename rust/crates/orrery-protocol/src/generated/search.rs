//! Generated from packages/protocol/src/search.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

pub const SEARCH_METHOD: &str = "search";

/// The shortest query the daemon scans for: one character would match nearly everything.
pub const SEARCH_MIN_QUERY: i64 = 2;

/// Artifacts larger than this are not read for a search; `artifacts.get` still shows them.
pub const SEARCH_ARTIFACT_MAX_BYTES: i64 = 256_000;

/// How long one call may scan before it answers with what it has.
pub const SEARCH_DEADLINE_MS: i64 = 1_500;

pub const SEARCH_KINDS: &[&str] = &["event", "artifact"];

orrery_schema::string_enum! {
    pub enum SearchKind {
        Event = "event",
        Artifact = "artifact",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchParams {
    /// Matched case-insensitively as a substring. Surrounding whitespace is ignored.
    pub query: String,
    /// One run. Absent: every run in the store the caller can see, newest first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// Which kinds of hit to look for. Absent: both.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kinds: Option<Vec<SearchKind>>,
    pub limit: i64,
}

impl SearchParams {
    /// The fields without a default. The others have theirs.
    pub fn new(query: String) -> Self {
        Self {
            query,
            run_id: None,
            kinds: None,
            limit: 20,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchEventHit {
    pub run_id: String,
    pub seq: i64,
    pub r#type: String,
    /// The step the event belongs to, as its route addresses it, when it belongs to one.
    pub step: Option<SearchEventHitStep>,
    pub excerpt: String,
}

impl Serialize for SearchEventHit {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "event")?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("type", &self.r#type)?;
        if let Some(value) = &self.step {
            map.serialize_entry("step", value)?;
        }
        map.serialize_entry("excerpt", &self.excerpt)?;
        map.end()
    }
}

impl SearchEventHit {
    pub const KIND: &'static str = "event";
}

impl SearchEventHit {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String, seq: i64, r#type: String, excerpt: String) -> Self {
        Self {
            run_id,
            seq,
            r#type,
            step: None,
            excerpt,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchArtifactHit {
    pub run_id: String,
    pub artifact_id: String,
    pub name: String,
    pub version: i64,
    pub excerpt: String,
}

impl Serialize for SearchArtifactHit {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "artifact")?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("artifactId", &self.artifact_id)?;
        map.serialize_entry("name", &self.name)?;
        map.serialize_entry("version", &self.version)?;
        map.serialize_entry("excerpt", &self.excerpt)?;
        map.end()
    }
}

impl SearchArtifactHit {
    pub const KIND: &'static str = "artifact";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum SearchHit {
    Event(SearchEventHit),
    Artifact(SearchArtifactHit),
}

impl<'de> Deserialize<'de> for SearchHit {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("event") => types::read(value).map(Self::Event),
            Some("artifact") => types::read(value).map(Self::Artifact),
            _ => Err(types::unknown_tag("SearchHit", "kind", &value)),
        }
    }
}

impl SearchHit {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Event(_) => "event",
            Self::Artifact(_) => "artifact",
        }
    }

    pub fn run_id(&self) -> &str {
        match self {
            Self::Event(inner) => &inner.run_id,
            Self::Artifact(inner) => &inner.run_id,
        }
    }

    pub fn excerpt(&self) -> &str {
        match self {
            Self::Event(inner) => &inner.excerpt,
            Self::Artifact(inner) => &inner.excerpt,
        }
    }
}

impl From<SearchEventHit> for SearchHit {
    fn from(value: SearchEventHit) -> Self {
        Self::Event(value)
    }
}

impl From<SearchArtifactHit> for SearchHit {
    fn from(value: SearchArtifactHit) -> Self {
        Self::Artifact(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    /// Newest run first; within a run, events in log order, then artifacts by name and version.
    pub hits: Vec<SearchHit>,
    /// Present when the scan stopped before the whole scope was read, and why.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated: Option<SearchResultTruncated>,
    /// How many runs were read, whole or in part.
    pub scanned_runs: i64,
    pub as_of: String,
}

impl SearchResult {
    /// The fields without a default. The others have theirs.
    pub fn new(hits: Vec<SearchHit>, scanned_runs: i64, as_of: String) -> Self {
        Self {
            hits,
            truncated: None,
            scanned_runs,
            as_of,
        }
    }
}

/// The step the event belongs to, as its route addresses it, when it belongs to one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchEventHitStep {
    pub node_id: String,
    pub attempt: i64,
}

orrery_schema::string_enum! {
    /// Present when the scan stopped before the whole scope was read, and why.
    pub enum SearchResultTruncated {
        Limit = "limit",
        Deadline = "deadline",
    }
}

/// `SearchKindSchema`
pub static SEARCH_KIND_SCHEMA: Schema = Schema::at(&super::GRAPH, 1828);
/// `SearchParamsSchema`
pub static SEARCH_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1837);
/// `Excerpt`
pub static EXCERPT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1838);
/// `SearchEventHitSchema`
pub static SEARCH_EVENT_HIT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1842);
/// `SearchArtifactHitSchema`
pub static SEARCH_ARTIFACT_HIT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1844);
/// `SearchHitSchema`
pub static SEARCH_HIT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1845);
/// `SearchResultSchema`
pub static SEARCH_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1849);
orrery_schema::parsed!(SearchParams, SEARCH_PARAMS_SCHEMA);
orrery_schema::parsed!(SearchEventHit, SEARCH_EVENT_HIT_SCHEMA);
orrery_schema::parsed!(SearchArtifactHit, SEARCH_ARTIFACT_HIT_SCHEMA);
orrery_schema::parsed!(SearchHit, SEARCH_HIT_SCHEMA);
orrery_schema::parsed!(SearchResult, SEARCH_RESULT_SCHEMA);
