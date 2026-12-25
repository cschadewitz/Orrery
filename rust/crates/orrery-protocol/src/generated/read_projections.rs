//! Generated from packages/protocol/src/read-projections.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::status::DisplayStatus;

/// Rows in a page when the caller names no `limit`.
pub const PROJECTION_PAGE_SIZE: i64 = 50;

/// Rows in any one list: a page, a run's steps, a run's artifact references.
pub const PROJECTION_MAX_PAGE_SIZE: i64 = 100;

/// UTF-8 bytes of text in one packet.
pub const PROJECTION_TEXT_BYTES: i64 = 16_384;

/// Bytes of one decoded reply or frame, capped before parsing.
pub const PROJECTION_PACKET_BYTES: i64 = 262_144;

/// Nesting of one body: the outermost value is depth 0, and nothing may sit deeper than this.
pub const PROJECTION_MAX_DEPTH: i64 = 16;

/// Characters in an id or an opaque revision.
pub const PROJECTION_ID_LENGTH: i64 = 512;

/// Characters in a run title or an attention summary.
pub const PROJECTION_SUMMARY_LENGTH: i64 = 500;

/// Characters in an opaque page cursor.
pub const PROJECTION_CURSOR_LENGTH: i64 = 2_048;

/// Characters in a capability, an attention source or another short machine word.
pub const PROJECTION_NAME_LENGTH: i64 = 80;

/// How much of a bounded collection a packet holds. Never inferred from a row count.
pub const PROJECTION_COMPLETENESS: &[&str] = &["complete", "truncated", "omitted"];

/// The type of [`PROJECTION_LIMITS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProjectionLimitsValues {
    pub page_size: i64,
    pub max_page_size: i64,
    pub text_bytes: i64,
    pub packet_bytes: i64,
}

/// {@link ProjectionLimitsSchema}'s one value.
pub const PROJECTION_LIMITS: ProjectionLimitsValues = ProjectionLimitsValues {
    page_size: 50,
    max_page_size: 100,
    text_bytes: 16_384,
    packet_bytes: 262_144,
};

/// The attention sources a build renders in full. Any other value renders generically.
pub const PROJECTION_ATTENTION_SOURCES: &[&str] = &["gate", "permission", "failure"];

/// A daemon sends at most one invalidation for one collection and one run in this long.
pub const PROJECTION_INVALIDATION_INTERVAL_MS: i64 = 1_000;

/// Why a body or a packet was refused. Fixed words: safe to log and to show.
pub const PROJECTION_REJECT_REASONS: &[&str] = &[
    "too-large",
    "invalid-utf8",
    "invalid-json",
    "duplicate-key",
    "nonfinite-number",
    "too-deep",
    "schema-major",
    "unknown-kind",
    "unexpected-kind",
    "protocol-major",
    "text-too-large",
    "invalid",
];

orrery_schema::string_enum! {
    pub enum ProjectionCompleteness {
        Complete = "complete",
        Truncated = "truncated",
        Omitted = "omitted",
    }
}

/// The limits a session states, so a consumer can hold a reply to them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct ProjectionLimits {}

impl Serialize for ProjectionLimits {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("pageSize", &50)?;
        map.serialize_entry("maxPageSize", &100)?;
        map.serialize_entry("textBytes", &16384)?;
        map.serialize_entry("packetBytes", &262144)?;
        map.end()
    }
}

impl ProjectionLimits {
    pub const PAGE_SIZE: i64 = 50;
    pub const MAX_PAGE_SIZE: i64 = 100;
    pub const TEXT_BYTES: i64 = 16384;
    pub const PACKET_BYTES: i64 = 262144;
}

/// Why a run, a step or an agent's handshake failed: the recorded code when it is a machine word,
/// never the error's text. A code that is not one is sent as `UNKNOWN`.
///
/// It carries no `retryable`: the log records what failed, not whether the executor would have
/// tried again, and a reader is not told something the daemon does not know. A later attempt at
/// the same node is a step row of its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectionFailure {
    pub code: String,
}

/// One step attempt of a run, as a run's detail lists it. A family adds fields beside these.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectionRunStep {
    pub step_run_id: String,
    pub node_id: String,
    /// The step's status: `running`, or `waiting` while its turn is held for a person.
    pub status: DisplayStatus,
    pub updated_at: String,
}

/// One run as a list or a detail shows it. A family adds fields beside these; it redefines none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectionRun {
    pub run_id: String,
    pub workflow_id: String,
    /// The step's status: `running`, or `waiting` while its turn is held for a person.
    pub status: DisplayStatus,
    /// The public projection of the run's title, never a launch variable or a prompt.
    pub title: String,
    pub updated_at: String,
    /// This run's own event position. Never compared with another run's.
    pub observed_seq: i64,
    pub steps: Vec<ProjectionRunStep>,
    pub artifacts: Vec<ProjectionRunArtifacts>,
    pub detail_completeness: ProjectionRunDetailCompleteness,
}

/// One page of runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectionRunsPage {
    pub items: Vec<ProjectionRun>,
    pub next_cursor: Option<String>,
    /// About the page of runs only; each run says how complete its own detail is.
    pub truncated: bool,
    /// The page no longer continues the one before it: drop the cursors and read page one.
    pub restart_required: bool,
}

impl ProjectionRunsPage {
    /// The fields without a default. The others have theirs.
    pub fn new(items: Vec<ProjectionRun>, truncated: bool, restart_required: bool) -> Self {
        Self {
            items,
            next_cursor: None,
            truncated,
            restart_required,
        }
    }
}

/// One thing that waits on a person.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectionAttentionItem {
    pub source: ProjectionAttentionItemSource,
    pub run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_run_id: Option<String>,
    /// A human-input id, not a Request id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// `durable`: recorded in the run's log. `live`: held open with an agent's turn, and gone with it.
    pub lifetime: ProjectionAttentionItemLifetime,
    pub state: ProjectionAttentionItemState,
    /// Public text that places the item. Never an option, an answer value or a tool call's arguments.
    pub summary: String,
    pub opened_at: String,
    /// Whether what would take an answer is there: a `live` item's agent turn can be gone.
    pub owner: ProjectionAttentionItemOwner,
    pub evidence: ProjectionAttentionItemEvidence,
}

impl ProjectionAttentionItem {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        source: ProjectionAttentionItemSource,
        run_id: String,
        lifetime: ProjectionAttentionItemLifetime,
        state: ProjectionAttentionItemState,
        summary: String,
        opened_at: String,
        owner: ProjectionAttentionItemOwner,
        evidence: ProjectionAttentionItemEvidence,
    ) -> Self {
        Self {
            source,
            run_id,
            step_run_id: None,
            request_id: None,
            lifetime,
            state,
            summary,
            opened_at,
            owner,
            evidence,
        }
    }
}

/// What is kept of an item whose `source` a build does not know: enough to place a row that says
/// something is waiting, and nothing whose meaning that source defines.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectionGenericAttentionItem {
    pub source: String,
    pub run_id: String,
    pub opened_at: String,
}

/// One page of what waits on a person.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectionAttentionPage {
    pub items: Vec<ProjectionAttentionPageItems>,
    /// The daemon's one count of what waits on a person. Never tallied from `items`.
    pub waiting: i64,
    pub next_cursor: Option<String>,
    pub truncated: bool,
}

impl ProjectionAttentionPage {
    /// The fields without a default. The others have theirs.
    pub fn new(items: Vec<ProjectionAttentionPageItems>, waiting: i64, truncated: bool) -> Self {
        Self {
            items,
            waiting,
            next_cursor: None,
            truncated,
        }
    }
}

/// An id, or an opaque revision.
pub type ProjectionId = String;

/// A short machine word.
pub type ProjectionName = String;

/// A count, a version component or a sequence: a nonnegative integer every consumer holds exactly.
pub type ProjectionCount = i64;

/// UTC only, so two consumers never disagree about an offset.
pub type ProjectionInstant = String;

/// An opaque page cursor: handed back as received, never read.
pub type ProjectionCursor = String;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectionRunArtifacts {
    pub artifact_id: String,
    pub step_run_id: String,
    pub media_type: String,
    /// Opaque: compared for equality only.
    pub revision: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectionRunDetailCompleteness {
    pub steps: ProjectionCompleteness,
    pub artifacts: ProjectionCompleteness,
}

orrery_schema::string_enum! {
    pub enum ProjectionAttentionItemSource {
        Gate = "gate",
        Permission = "permission",
        Failure = "failure",
    }
}

orrery_schema::string_enum! {
    /// `durable`: recorded in the run's log. `live`: held open with an agent's turn, and gone with it.
    pub enum ProjectionAttentionItemLifetime {
        Durable = "durable",
        Live = "live",
    }
}

orrery_schema::string_enum! {
    pub enum ProjectionAttentionItemState {
        Pending = "pending",
        Answered = "answered",
        Expired = "expired",
    }
}

orrery_schema::string_enum! {
    /// Whether what would take an answer is there: a `live` item's agent turn can be gone.
    pub enum ProjectionAttentionItemOwner {
        Available = "available",
        Unavailable = "unavailable",
        Unknown = "unknown",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectionAttentionItemEvidence {
    pub completeness: ProjectionCompleteness,
    pub artifact_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum ProjectionAttentionPageItems {
    ProjectionAttentionItem(ProjectionAttentionItem),
    ProjectionGenericAttentionItem(ProjectionGenericAttentionItem),
}

impl<'de> Deserialize<'de> for ProjectionAttentionPageItems {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if types::only(
            &value,
            &[
                "source",
                "runId",
                "stepRunId",
                "requestId",
                "lifetime",
                "state",
                "summary",
                "openedAt",
                "owner",
                "evidence",
            ],
        ) && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::ProjectionAttentionItem(inner));
        }
        if types::only(&value, &["source", "runId", "openedAt"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::ProjectionGenericAttentionItem(inner));
        }
        Err(types::no_variant("ProjectionAttentionPageItems"))
    }
}

impl From<ProjectionAttentionItem> for ProjectionAttentionPageItems {
    fn from(value: ProjectionAttentionItem) -> Self {
        Self::ProjectionAttentionItem(value)
    }
}

impl From<ProjectionGenericAttentionItem> for ProjectionAttentionPageItems {
    fn from(value: ProjectionGenericAttentionItem) -> Self {
        Self::ProjectionGenericAttentionItem(value)
    }
}

/// `ProjectionIdSchema`
pub static PROJECTION_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 885);
/// `ProjectionNameSchema`
pub static PROJECTION_NAME_SCHEMA: Schema = Schema::at(&super::GRAPH, 886);
/// `ProjectionCountSchema`
pub static PROJECTION_COUNT_SCHEMA: Schema = Schema::at(&super::GRAPH, 887);
/// `ProjectionInstantSchema`
pub static PROJECTION_INSTANT_SCHEMA: Schema = Schema::at(&super::GRAPH, 888);
/// `ProjectionCursorSchema`
pub static PROJECTION_CURSOR_SCHEMA: Schema = Schema::at(&super::GRAPH, 889);
/// `ProjectionCompletenessSchema`
pub static PROJECTION_COMPLETENESS_SCHEMA: Schema = Schema::at(&super::GRAPH, 890);
/// `ProjectionLimitsSchema`
pub static PROJECTION_LIMITS_SCHEMA: Schema = Schema::at(&super::GRAPH, 895);
/// `ProjectionFailureSchema`
pub static PROJECTION_FAILURE_SCHEMA: Schema = Schema::at(&super::GRAPH, 897);
/// `ProjectionRunStepSchema`
pub static PROJECTION_RUN_STEP_SCHEMA: Schema = Schema::at(&super::GRAPH, 898);
/// `ProjectionRunSchema`
pub static PROJECTION_RUN_SCHEMA: Schema = Schema::at(&super::GRAPH, 905);
/// `ProjectionRunsPageSchema`
pub static PROJECTION_RUNS_PAGE_SCHEMA: Schema = Schema::at(&super::GRAPH, 908);
/// `ProjectionAttentionItemSchema`
pub static PROJECTION_ATTENTION_ITEM_SCHEMA: Schema = Schema::at(&super::GRAPH, 916);
/// `ProjectionGenericAttentionItemSchema`
pub static PROJECTION_GENERIC_ATTENTION_ITEM_SCHEMA: Schema = Schema::at(&super::GRAPH, 918);
/// `ProjectionAttentionPageSchema`
pub static PROJECTION_ATTENTION_PAGE_SCHEMA: Schema = Schema::at(&super::GRAPH, 921);
orrery_schema::parsed!(ProjectionLimits, PROJECTION_LIMITS_SCHEMA);
orrery_schema::parsed!(ProjectionFailure, PROJECTION_FAILURE_SCHEMA);
orrery_schema::parsed!(ProjectionRunStep, PROJECTION_RUN_STEP_SCHEMA);
orrery_schema::parsed!(ProjectionRun, PROJECTION_RUN_SCHEMA);
orrery_schema::parsed!(ProjectionRunsPage, PROJECTION_RUNS_PAGE_SCHEMA);
orrery_schema::parsed!(ProjectionAttentionItem, PROJECTION_ATTENTION_ITEM_SCHEMA);
orrery_schema::parsed!(ProjectionGenericAttentionItem, PROJECTION_GENERIC_ATTENTION_ITEM_SCHEMA);
orrery_schema::parsed!(ProjectionAttentionPage, PROJECTION_ATTENTION_PAGE_SCHEMA);
