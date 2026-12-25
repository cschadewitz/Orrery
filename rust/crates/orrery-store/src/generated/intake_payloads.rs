//! Generated from packages/store/src/intake-payloads.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use orrery_model::generated::model_feedback_triggers::FeedbackReviewState;

/// The feedback itself, per kind: what the content digest is over.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum FeedbackPayload {
    Review(FeedbackPayloadReview),
    ReviewComment(FeedbackPayloadReviewComment),
    IssueComment(FeedbackPayloadIssueComment),
}

impl<'de> Deserialize<'de> for FeedbackPayload {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("review") => types::read(value).map(Self::Review),
            Some("review_comment") => types::read(value).map(Self::ReviewComment),
            Some("issue_comment") => types::read(value).map(Self::IssueComment),
            _ => Err(types::unknown_tag("FeedbackPayload", "kind", &value)),
        }
    }
}

impl FeedbackPayload {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Review(_) => "review",
            Self::ReviewComment(_) => "review_comment",
            Self::IssueComment(_) => "issue_comment",
        }
    }

    pub fn native_id(&self) -> i64 {
        match self {
            Self::Review(inner) => inner.native_id,
            Self::ReviewComment(inner) => inner.native_id,
            Self::IssueComment(inner) => inner.native_id,
        }
    }

    pub fn body(&self) -> &str {
        match self {
            Self::Review(inner) => &inner.body,
            Self::ReviewComment(inner) => &inner.body,
            Self::IssueComment(inner) => &inner.body,
        }
    }
}

impl From<FeedbackPayloadReview> for FeedbackPayload {
    fn from(value: FeedbackPayloadReview) -> Self {
        Self::Review(value)
    }
}

impl From<FeedbackPayloadReviewComment> for FeedbackPayload {
    fn from(value: FeedbackPayloadReviewComment) -> Self {
        Self::ReviewComment(value)
    }
}

impl From<FeedbackPayloadIssueComment> for FeedbackPayload {
    fn from(value: FeedbackPayloadIssueComment) -> Self {
        Self::IssueComment(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackPayloadReview {
    /// The provider's numeric id for the review or comment.
    pub native_id: i64,
    pub state: FeedbackReviewState,
    pub body: String,
}

impl Serialize for FeedbackPayloadReview {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "review")?;
        map.serialize_entry("nativeId", &self.native_id)?;
        map.serialize_entry("state", &self.state)?;
        map.serialize_entry("body", &self.body)?;
        map.end()
    }
}

impl FeedbackPayloadReview {
    pub const KIND: &'static str = "review";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackPayloadReviewComment {
    /// The provider's numeric id for the review or comment.
    pub native_id: i64,
    pub review_id: Option<i64>,
    pub in_reply_to_id: Option<i64>,
    pub path: String,
    pub line: Option<i64>,
    pub body: String,
}

impl Serialize for FeedbackPayloadReviewComment {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "review_comment")?;
        map.serialize_entry("nativeId", &self.native_id)?;
        map.serialize_entry("reviewId", &self.review_id)?;
        if let Some(value) = &self.in_reply_to_id {
            map.serialize_entry("inReplyToId", value)?;
        }
        map.serialize_entry("path", &self.path)?;
        map.serialize_entry("line", &self.line)?;
        map.serialize_entry("body", &self.body)?;
        map.end()
    }
}

impl FeedbackPayloadReviewComment {
    pub const KIND: &'static str = "review_comment";
}

impl FeedbackPayloadReviewComment {
    /// The fields without a default. The others have theirs.
    pub fn new(native_id: i64, path: String, body: String) -> Self {
        Self {
            native_id,
            review_id: None,
            in_reply_to_id: None,
            path,
            line: None,
            body,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackPayloadIssueComment {
    /// The provider's numeric id for the review or comment.
    pub native_id: i64,
    pub body: String,
}

impl Serialize for FeedbackPayloadIssueComment {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "issue_comment")?;
        map.serialize_entry("nativeId", &self.native_id)?;
        map.serialize_entry("body", &self.body)?;
        map.end()
    }
}

impl FeedbackPayloadIssueComment {
    pub const KIND: &'static str = "issue_comment";
}

/// `Id`
pub static ID_SCHEMA: Schema = Schema::at(&orrery_model::generated::GRAPH, 1311);
/// `Body`
pub static BODY_SCHEMA: Schema = Schema::at(&super::GRAPH, 155);
/// `FeedbackPayloadSchema`
pub static FEEDBACK_PAYLOAD_SCHEMA: Schema = Schema::at(&super::GRAPH, 165);
orrery_schema::parsed!(FeedbackPayload, FEEDBACK_PAYLOAD_SCHEMA);
