//! Generated from packages/protocol/src/intake.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use orrery_model::generated::model_feedback_triggers::{FeedbackEventKind, FeedbackEventState, FeedbackReviewState};

pub const INTAKE_LIST_METHOD: &str = "intake.list";

pub const INTAKE_GET_METHOD: &str = "intake.get";

pub const INTAKE_READ_METHODS: &[&str] = &["intake.list", "intake.get"];

/// The default and largest page `intake.list` returns.
pub const INTAKE_PAGE_DEFAULT: i64 = 50;

pub const INTAKE_PAGE_MAX: i64 = 200;

/// The largest feedback text one observation carries (the batch bound is 64 KiB).
pub const INTAKE_PAYLOAD_MAX: i64 = 65_536;

/// One observation, as the journal recorded it, without its text or where the text is kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntakeEventView {
    pub event_id: String,
    pub binding_id: String,
    pub provider: IntakeEventViewProvider,
    pub repository_id: i64,
    pub pr_number: i64,
    pub pr_node_id: String,
    pub kind: FeedbackEventKind,
    pub native_id: i64,
    /// `review_comment`: the review it belongs to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_id: Option<i64>,
    /// `review`: its state when observed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_state: Option<FeedbackReviewState>,
    pub actor: IntakeEventViewActor,
    pub observed_at: String,
    pub observation_seq: i64,
    pub head_sha: String,
    pub content_digest: String,
    pub state: FeedbackEventState,
    /// A `FeedbackReasonCode`, as a string so a newer daemon's code still parses.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Whether protected storage holds the text (it may be compacted away after the event is done).
    pub has_payload: bool,
}

impl IntakeEventView {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        event_id: String,
        binding_id: String,
        provider: IntakeEventViewProvider,
        repository_id: i64,
        pr_number: i64,
        pr_node_id: String,
        kind: FeedbackEventKind,
        native_id: i64,
        actor: IntakeEventViewActor,
        observed_at: String,
        observation_seq: i64,
        head_sha: String,
        content_digest: String,
        state: FeedbackEventState,
        has_payload: bool,
    ) -> Self {
        Self {
            event_id,
            binding_id,
            provider,
            repository_id,
            pr_number,
            pr_node_id,
            kind,
            native_id,
            review_id: None,
            review_state: None,
            actor,
            observed_at,
            observation_seq,
            head_sha,
            content_digest,
            state,
            reason: None,
            has_payload,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntakeListParams {
    pub binding_id: String,
    /// Observations after this `observationSeq`. Absent: from the start.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

impl IntakeListParams {
    /// The fields without a default. The others have theirs.
    pub fn new(binding_id: String) -> Self {
        Self {
            binding_id,
            after: None,
            limit: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntakeListResult {
    pub events: Vec<IntakeEventView>,
    /// Pass as `after` for the next page; absent when this page reached the journal's end.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<i64>,
    pub as_of: String,
}

impl IntakeListResult {
    /// The fields without a default. The others have theirs.
    pub fn new(events: Vec<IntakeEventView>, as_of: String) -> Self {
        Self {
            events,
            next: None,
            as_of,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntakeGetParams {
    pub binding_id: String,
    pub event_id: String,
    /// Also return the feedback text. Needs `artifacts.read`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload: Option<bool>,
}

impl IntakeGetParams {
    /// The fields without a default. The others have theirs.
    pub fn new(binding_id: String, event_id: String) -> Self {
        Self {
            binding_id,
            event_id,
            payload: None,
        }
    }
}

/// The feedback text of one observation: untrusted data, to be shown and never acted on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum IntakePayloadView {
    Present(IntakePayloadViewPresent),
    Gone(IntakePayloadViewGone),
}

impl<'de> Deserialize<'de> for IntakePayloadView {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("present") => types::read(value).map(Self::Present),
            Some("gone") => types::read(value).map(Self::Gone),
            _ => Err(types::unknown_tag("IntakePayloadView", "state", &value)),
        }
    }
}

impl IntakePayloadView {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Present(_) => "present",
            Self::Gone(_) => "gone",
        }
    }
}

impl From<IntakePayloadViewPresent> for IntakePayloadView {
    fn from(value: IntakePayloadViewPresent) -> Self {
        Self::Present(value)
    }
}

impl From<IntakePayloadViewGone> for IntakePayloadView {
    fn from(value: IntakePayloadViewGone) -> Self {
        Self::Gone(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntakeGetResult {
    pub event: IntakeEventView,
    /// Present only when asked for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload: Option<IntakePayloadView>,
    pub as_of: String,
}

impl IntakeGetResult {
    /// The fields without a default. The others have theirs.
    pub fn new(event: IntakeEventView, as_of: String) -> Self {
        Self {
            event,
            payload: None,
            as_of,
        }
    }
}

orrery_schema::string_enum! {
    pub enum IntakeEventViewProvider {
        Github = "github",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntakeEventViewActor {
    pub id: i64,
    pub login: String,
    pub r#type: IntakeEventViewActorType,
}

orrery_schema::string_enum! {
    pub enum IntakeEventViewActorType {
        User = "user",
        Bot = "bot",
        Other = "other",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct IntakePayloadViewPresent {
    pub body: String,
    /// `review_comment`: the file and line it is on.
    pub path: Option<String>,
    pub line: Option<i64>,
}

impl Serialize for IntakePayloadViewPresent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "present")?;
        map.serialize_entry("body", &self.body)?;
        if let Some(value) = &self.path {
            map.serialize_entry("path", value)?;
        }
        if let Some(value) = &self.line {
            map.serialize_entry("line", value)?;
        }
        map.end()
    }
}

impl IntakePayloadViewPresent {
    pub const STATE: &'static str = "present";
}

impl IntakePayloadViewPresent {
    /// The fields without a default. The others have theirs.
    pub fn new(body: String) -> Self {
        Self {
            body,
            path: None,
            line: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct IntakePayloadViewGone {}

impl Serialize for IntakePayloadViewGone {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "gone")?;
        map.end()
    }
}

impl IntakePayloadViewGone {
    pub const STATE: &'static str = "gone";
}

/// `Id`
pub static ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 2159);
/// `ProviderId`
pub static PROVIDER_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 2160);
/// `Seq`
pub static SEQ_SCHEMA: Schema = Schema::at(&super::GRAPH, 2161);
/// `IntakeEventViewSchema`
pub static INTAKE_EVENT_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 2168);
/// `IntakeListParamsSchema`
pub static INTAKE_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2170);
/// `IntakeListResultSchema`
pub static INTAKE_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2172);
/// `IntakeGetParamsSchema`
pub static INTAKE_GET_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2173);
/// `IntakePayloadViewSchema`
pub static INTAKE_PAYLOAD_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 2178);
/// `IntakeGetResultSchema`
pub static INTAKE_GET_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2180);
orrery_schema::parsed!(IntakeEventView, INTAKE_EVENT_VIEW_SCHEMA);
orrery_schema::parsed!(IntakeListParams, INTAKE_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(IntakeListResult, INTAKE_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(IntakeGetParams, INTAKE_GET_PARAMS_SCHEMA);
orrery_schema::parsed!(IntakePayloadView, INTAKE_PAYLOAD_VIEW_SCHEMA);
orrery_schema::parsed!(IntakeGetResult, INTAKE_GET_RESULT_SCHEMA);
