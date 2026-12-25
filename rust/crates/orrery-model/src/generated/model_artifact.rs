//! Generated from packages/core/src/model/artifact.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

/// Kinds shipped with Orrery. Plugins may register additional kinds.
pub const BUILTIN_ARTIFACT_KINDS: &[&str] = &[
    "request",
    "decomposition",
    "intent",
    "spec",
    "plan",
    "implementation",
    "test-report",
    "review",
    "deploy-report",
    "metrics-report",
    "decision",
    "risk-register",
    "decision-matrix",
    "schedule",
    "generic",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactProvenance {
    pub run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
}

impl ArtifactProvenance {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String) -> Self {
        Self {
            run_id,
            step_run_id: None,
            node_id: None,
            agent_session_id: None,
            agent_id: None,
            host_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Artifact {
    pub id: String,
    pub kind: String,
    /// Logical name within a run, e.g. "spec" or "review-2". Defaults to kind.
    pub name: String,
    /// Absolute path on the host where the artifact was materialised, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub media_type: String,
    pub content_hash: String,
    pub size: i64,
    /// Monotonic per (run, name); a re-run of a step produces version+1.
    pub version: i64,
    pub produced_by: ArtifactProvenance,
    /// Artifacts this one was derived from (inputs to the producing step).
    pub parents: Vec<String>,
    /// Structured data lifted from front matter / JSON body.
    pub data: IndexMap<String, Value>,
    pub created_at: String,
}

impl Artifact {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        kind: String,
        name: String,
        content_hash: String,
        size: i64,
        version: i64,
        produced_by: ArtifactProvenance,
        created_at: String,
    ) -> Self {
        Self {
            id,
            kind,
            name,
            path: None,
            media_type: "text/markdown".to_owned(),
            content_hash,
            size,
            version,
            produced_by,
            parents: Vec::new(),
            data: IndexMap::new(),
            created_at,
        }
    }
}

/// Validation rules a node can attach to an artifact it expects.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactValidation {
    /// Front-matter fields that must be present and non-empty. Exact keys precede dotted paths.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required_fields: Option<Vec<String>>,
    /// Allowed values per front-matter field (exact key or dotted path), e.g. { verdict: \["approve"] }.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field_values: Option<IndexMap<String, Vec<String>>>,
    /// Minimum body length in characters (guards against empty files).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_body_length: Option<i64>,
}

/// What a node promises to produce. `path` is a template rendered against the
/// step context, e.g. ".orrery/artifacts/{{workItem.slug}}/spec.md".
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactSpec {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    pub required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub validate: Option<ArtifactValidation>,
}

impl ArtifactSpec {
    /// The fields without a default. The others have theirs.
    pub fn new(kind: String, path: String) -> Self {
        Self {
            kind,
            name: None,
            path,
            media_type: None,
            required: true,
            validate: None,
        }
    }
}

/// How a node refers to artifacts it consumes. Resolution order: an explicit
/// `fromNode` beats `kind`/`name` lookups; `latest` picks the highest version
/// visible to the run (including parent runs, so sub-workflows see their
/// caller's artifacts).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactRef {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_node: Option<String>,
    /// Alias used in the template context (`inputs.\<as>`). Defaults to the resolved artifact's name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#as: Option<String>,
    pub required: bool,
}

impl Default for ArtifactRef {
    fn default() -> Self {
        Self {
            kind: None,
            name: None,
            from_node: None,
            r#as: None,
            required: true,
        }
    }
}

/// A typed step result (#1172): the agent's final answer, as JSON that matches `schema`.
/// A driver that supports it asks the agent for that shape (Codex's `turn/start`
/// `outputSchema`); the engine checks the answer and records it as an artifact of `kind`,
/// named `name` (default: the node id), with media type `application/json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepOutput {
    /// A JSON Schema whose root is `type: object`.
    pub schema: IndexMap<String, Value>,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl StepOutput {
    /// The fields without a default. The others have theirs.
    pub fn new(schema: IndexMap<String, Value>) -> Self {
        Self {
            schema,
            kind: "generic".to_owned(),
            name: None,
        }
    }
}

/// A code review step (#1176): the agent runs its own code review of `target` in a session that
/// cannot write, instead of a prompt, and the engine records the findings as an artifact of
/// `kind` (default `review`), named `name` (default: the node id), with media type
/// `text/markdown`. Only drivers that run a review read-only take it (`codex-app-server`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum StepReview {
    UncommittedChanges(StepReviewUncommittedChanges),
    BaseBranch(StepReviewBaseBranch),
    Commit(StepReviewCommit),
}

impl<'de> Deserialize<'de> for StepReview {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("target").and_then(Value::as_str) {
            Some("uncommitted-changes") => types::read(value).map(Self::UncommittedChanges),
            Some("base-branch") => types::read(value).map(Self::BaseBranch),
            Some("commit") => types::read(value).map(Self::Commit),
            _ => Err(types::unknown_tag("StepReview", "target", &value)),
        }
    }
}

impl StepReview {
    pub fn target(&self) -> &'static str {
        match self {
            Self::UncommittedChanges(_) => "uncommitted-changes",
            Self::BaseBranch(_) => "base-branch",
            Self::Commit(_) => "commit",
        }
    }

    pub fn kind(&self) -> &str {
        match self {
            Self::UncommittedChanges(inner) => &inner.kind,
            Self::BaseBranch(inner) => &inner.kind,
            Self::Commit(inner) => &inner.kind,
        }
    }

    pub fn name(&self) -> Option<&str> {
        match self {
            Self::UncommittedChanges(inner) => inner.name.as_deref(),
            Self::BaseBranch(inner) => inner.name.as_deref(),
            Self::Commit(inner) => inner.name.as_deref(),
        }
    }
}

impl From<StepReviewUncommittedChanges> for StepReview {
    fn from(value: StepReviewUncommittedChanges) -> Self {
        Self::UncommittedChanges(value)
    }
}

impl From<StepReviewBaseBranch> for StepReview {
    fn from(value: StepReviewBaseBranch) -> Self {
        Self::BaseBranch(value)
    }
}

impl From<StepReviewCommit> for StepReview {
    fn from(value: StepReviewCommit) -> Self {
        Self::Commit(value)
    }
}

/// A command step (#1180): the agent's own sandbox runs `run` (an argv vector, no shell unless
/// it names one) without a model turn, once Orrery's policy allows it as it would the agent's
/// command. The engine records `{ exitCode, stdout, stderr }` as an artifact of `kind` (default
/// `command`), named `name` (default: the node id), with media type `application/json`; a
/// command that exits non-zero fails the step after that. Only drivers that run one take it
/// (`codex-app-server`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepCommand {
    pub run: Vec<String>,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl StepCommand {
    /// The fields without a default. The others have theirs.
    pub fn new(run: Vec<String>) -> Self {
        Self {
            run,
            kind: "command".to_owned(),
            name: None,
        }
    }
}

pub type ArtifactKind = String;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct StepReviewUncommittedChanges {
    pub kind: String,
    pub name: Option<String>,
}

impl Serialize for StepReviewUncommittedChanges {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("target", "uncommitted-changes")?;
        map.serialize_entry("kind", &self.kind)?;
        if let Some(value) = &self.name {
            map.serialize_entry("name", value)?;
        }
        map.end()
    }
}

impl StepReviewUncommittedChanges {
    pub const TARGET: &'static str = "uncommitted-changes";
}

impl Default for StepReviewUncommittedChanges {
    fn default() -> Self {
        Self {
            kind: "review".to_owned(),
            name: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct StepReviewBaseBranch {
    pub branch: String,
    pub kind: String,
    pub name: Option<String>,
}

impl Serialize for StepReviewBaseBranch {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("target", "base-branch")?;
        map.serialize_entry("branch", &self.branch)?;
        map.serialize_entry("kind", &self.kind)?;
        if let Some(value) = &self.name {
            map.serialize_entry("name", value)?;
        }
        map.end()
    }
}

impl StepReviewBaseBranch {
    pub const TARGET: &'static str = "base-branch";
}

impl StepReviewBaseBranch {
    /// The fields without a default. The others have theirs.
    pub fn new(branch: String) -> Self {
        Self {
            branch,
            kind: "review".to_owned(),
            name: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct StepReviewCommit {
    pub sha: String,
    pub title: Option<String>,
    pub kind: String,
    pub name: Option<String>,
}

impl Serialize for StepReviewCommit {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("target", "commit")?;
        map.serialize_entry("sha", &self.sha)?;
        if let Some(value) = &self.title {
            map.serialize_entry("title", value)?;
        }
        map.serialize_entry("kind", &self.kind)?;
        if let Some(value) = &self.name {
            map.serialize_entry("name", value)?;
        }
        map.end()
    }
}

impl StepReviewCommit {
    pub const TARGET: &'static str = "commit";
}

impl StepReviewCommit {
    /// The fields without a default. The others have theirs.
    pub fn new(sha: String) -> Self {
        Self {
            sha,
            title: None,
            kind: "review".to_owned(),
            name: None,
        }
    }
}

/// `ArtifactKindSchema`
pub static ARTIFACT_KIND_SCHEMA: Schema = Schema::at(&super::GRAPH, 401);
/// `ArtifactProvenanceSchema`
pub static ARTIFACT_PROVENANCE_SCHEMA: Schema = Schema::at(&super::GRAPH, 402);
/// `ArtifactSchema`
pub static ARTIFACT_SCHEMA: Schema = Schema::at(&super::GRAPH, 404);
/// `ArtifactValidationSchema`
pub static ARTIFACT_VALIDATION_SCHEMA: Schema = Schema::at(&super::GRAPH, 408);
/// `ArtifactSpecSchema`
pub static ARTIFACT_SPEC_SCHEMA: Schema = Schema::at(&super::GRAPH, 410);
/// `ArtifactRefSchema`
pub static ARTIFACT_REF_SCHEMA: Schema = Schema::at(&super::GRAPH, 412);
/// `StepOutputSchema`
pub static STEP_OUTPUT_SCHEMA: Schema = Schema::at(&super::GRAPH, 414);
/// `StepReviewSchema`
pub static STEP_REVIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 424);
/// `StepCommandSchema`
pub static STEP_COMMAND_SCHEMA: Schema = Schema::at(&super::GRAPH, 427);
orrery_schema::parsed!(ArtifactProvenance, ARTIFACT_PROVENANCE_SCHEMA);
orrery_schema::parsed!(Artifact, ARTIFACT_SCHEMA);
orrery_schema::parsed!(ArtifactValidation, ARTIFACT_VALIDATION_SCHEMA);
orrery_schema::parsed!(ArtifactSpec, ARTIFACT_SPEC_SCHEMA);
orrery_schema::parsed!(ArtifactRef, ARTIFACT_REF_SCHEMA);
orrery_schema::parsed!(StepOutput, STEP_OUTPUT_SCHEMA);
orrery_schema::parsed!(StepReview, STEP_REVIEW_SCHEMA);
orrery_schema::parsed!(StepCommand, STEP_COMMAND_SCHEMA);
