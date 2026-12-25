//! Generated from packages/engine/src/triggers/address-feedback.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use orrery_model::generated::model_feedback_triggers::{FeedbackDispatchIntentCommandVars, FeedbackReviewState};

/// An item's canonical protected payload, exactly as intake stores it and as its content digest is
/// computed (`sha256:` and `documentVersion` of it, #450): the reviewer's text and where it points.
/// Kept in step with the intake payload schema; any difference refuses (the digest cannot match).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum AddressFeedbackPayload {
    Review(AddressFeedbackPayloadReview),
    ReviewComment(AddressFeedbackPayloadReviewComment),
    IssueComment(AddressFeedbackPayloadIssueComment),
}

impl<'de> Deserialize<'de> for AddressFeedbackPayload {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("review") => types::read(value).map(Self::Review),
            Some("review_comment") => types::read(value).map(Self::ReviewComment),
            Some("issue_comment") => types::read(value).map(Self::IssueComment),
            _ => Err(types::unknown_tag("AddressFeedbackPayload", "kind", &value)),
        }
    }
}

impl AddressFeedbackPayload {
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

impl From<AddressFeedbackPayloadReview> for AddressFeedbackPayload {
    fn from(value: AddressFeedbackPayloadReview) -> Self {
        Self::Review(value)
    }
}

impl From<AddressFeedbackPayloadReviewComment> for AddressFeedbackPayload {
    fn from(value: AddressFeedbackPayloadReviewComment) -> Self {
        Self::ReviewComment(value)
    }
}

impl From<AddressFeedbackPayloadIssueComment> for AddressFeedbackPayload {
    fn from(value: AddressFeedbackPayloadIssueComment) -> Self {
        Self::IssueComment(value)
    }
}

/// One batch item, as the protected source gives it back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddressFeedbackItem {
    pub event_id: String,
    /// Display only: who wrote it, never compared. A provider login, so it carries no markup.
    pub reviewer_login: String,
    /// The canonical payload, checked against the batch's sealed content digest before any use.
    pub payload: AddressFeedbackPayload,
}

/// The answer the agent writes, as its deliverable's front matter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedbackOutcome {
    pub items: Vec<FeedbackOutcomeItems>,
}

/// The launch vars a dispatch admits the run with: ids only, never text from feedback.
pub type AddressFeedbackLaunch = FeedbackDispatchIntentCommandVars;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddressFeedbackPayloadReview {
    /// The provider's numeric id for the review or comment.
    pub native_id: i64,
    pub state: FeedbackReviewState,
    pub body: String,
}

impl Serialize for AddressFeedbackPayloadReview {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "review")?;
        map.serialize_entry("nativeId", &self.native_id)?;
        map.serialize_entry("state", &self.state)?;
        map.serialize_entry("body", &self.body)?;
        map.end()
    }
}

impl AddressFeedbackPayloadReview {
    pub const KIND: &'static str = "review";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddressFeedbackPayloadReviewComment {
    /// The provider's numeric id for the review or comment.
    pub native_id: i64,
    pub review_id: Option<i64>,
    pub in_reply_to_id: Option<i64>,
    pub path: String,
    pub line: Option<i64>,
    pub body: String,
}

impl Serialize for AddressFeedbackPayloadReviewComment {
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

impl AddressFeedbackPayloadReviewComment {
    pub const KIND: &'static str = "review_comment";
}

impl AddressFeedbackPayloadReviewComment {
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
pub struct AddressFeedbackPayloadIssueComment {
    /// The provider's numeric id for the review or comment.
    pub native_id: i64,
    pub body: String,
}

impl Serialize for AddressFeedbackPayloadIssueComment {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "issue_comment")?;
        map.serialize_entry("nativeId", &self.native_id)?;
        map.serialize_entry("body", &self.body)?;
        map.end()
    }
}

impl AddressFeedbackPayloadIssueComment {
    pub const KIND: &'static str = "issue_comment";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedbackOutcomeItems {
    pub id: String,
    pub status: FeedbackOutcomeItemsStatus,
    pub note: String,
}

impl FeedbackOutcomeItems {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, status: FeedbackOutcomeItemsStatus) -> Self {
        Self {
            id,
            status,
            note: String::new(),
        }
    }
}

orrery_schema::string_enum! {
    pub enum FeedbackOutcomeItemsStatus {
        Addressed = "addressed",
        Unaddressed = "unaddressed",
        NeedsDecision = "needs-decision",
    }
}

/// `AddressFeedbackLaunchSchema`
pub static ADDRESS_FEEDBACK_LAUNCH_SCHEMA: Schema = Schema::at(&super::GRAPH, 1);
/// `PayloadId`
pub static PAYLOAD_ID_SCHEMA: Schema = Schema::at(&orrery_model::generated::GRAPH, 1308);
/// `PayloadBody`
pub static PAYLOAD_BODY_SCHEMA: Schema = Schema::at(&super::GRAPH, 2);
/// `AddressFeedbackPayloadSchema`
pub static ADDRESS_FEEDBACK_PAYLOAD_SCHEMA: Schema = Schema::at(&super::GRAPH, 14);
/// `AddressFeedbackItemSchema`
pub static ADDRESS_FEEDBACK_ITEM_SCHEMA: Schema = Schema::at(&super::GRAPH, 17);
/// `FeedbackOutcomeSchema`
pub static FEEDBACK_OUTCOME_SCHEMA: Schema = Schema::at(&super::GRAPH, 23);
orrery_schema::parsed!(AddressFeedbackPayload, ADDRESS_FEEDBACK_PAYLOAD_SCHEMA);
orrery_schema::parsed!(AddressFeedbackItem, ADDRESS_FEEDBACK_ITEM_SCHEMA);
orrery_schema::parsed!(FeedbackOutcome, FEEDBACK_OUTCOME_SCHEMA);
