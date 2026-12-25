//! Generated from packages/integrations/src/github/read-client.ts by rust/schema-export. Do not edit.

use serde::Deserialize;
use serde::Serialize;

use orrery_model::generated::model_feedback_triggers::FeedbackReviewState;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountWire {
    pub id: i64,
    pub login: String,
    pub r#type: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryWire {
    pub id: i64,
    pub node_id: String,
    pub name: String,
    pub full_name: String,
    pub owner: AccountWire,
    pub private: bool,
    pub fork: bool,
    pub default_branch: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelWire {
    pub id: i64,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestWire {
    pub id: i64,
    pub node_id: String,
    pub number: i64,
    pub state: PullRequestWireState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft: Option<bool>,
    pub user: Option<AccountWire>,
    pub labels: Vec<PullRequestWireLabels>,
    pub head: PullRequestWireHead,
    pub base: PullRequestWireBase,
    pub updated_at: String,
}

impl PullRequestWire {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: i64,
        node_id: String,
        number: i64,
        state: PullRequestWireState,
        labels: Vec<PullRequestWireLabels>,
        head: PullRequestWireHead,
        base: PullRequestWireBase,
        updated_at: String,
    ) -> Self {
        Self {
            id,
            node_id,
            number,
            state,
            draft: None,
            user: None,
            labels,
            head,
            base,
            updated_at,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewWire {
    pub id: i64,
    pub node_id: String,
    pub user: Option<AccountWire>,
    pub body: Option<String>,
    pub state: FeedbackReviewState,
    pub commit_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub submitted_at: Option<String>,
}

impl ReviewWire {
    /// The fields without a default. The others have theirs.
    pub fn new(id: i64, node_id: String, state: FeedbackReviewState) -> Self {
        Self {
            id,
            node_id,
            user: None,
            body: None,
            state,
            commit_id: None,
            submitted_at: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewCommentWire {
    pub id: i64,
    pub node_id: String,
    pub pull_request_review_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_reply_to_id: Option<i64>,
    pub user: Option<AccountWire>,
    pub body: String,
    pub path: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "orrery_js::double_option::deserialize"
    )]
    pub line: Option<Option<i64>>,
    pub commit_id: String,
    pub updated_at: String,
}

impl ReviewCommentWire {
    /// The fields without a default. The others have theirs.
    pub fn new(id: i64, node_id: String, body: String, path: String, commit_id: String, updated_at: String) -> Self {
        Self {
            id,
            node_id,
            pull_request_review_id: None,
            in_reply_to_id: None,
            user: None,
            body,
            path,
            line: None,
            commit_id,
            updated_at,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueCommentWire {
    pub id: i64,
    pub node_id: String,
    pub user: Option<AccountWire>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "orrery_js::double_option::deserialize"
    )]
    pub body: Option<Option<String>>,
    pub updated_at: String,
}

impl IssueCommentWire {
    /// The fields without a default. The others have theirs.
    pub fn new(id: i64, node_id: String, updated_at: String) -> Self {
        Self {
            id,
            node_id,
            user: None,
            body: None,
            updated_at,
        }
    }
}

orrery_schema::string_enum! {
    pub enum PullRequestWireState {
        Open = "open",
        Closed = "closed",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestWireLabels {
    pub id: i64,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestWireHead {
    pub r#ref: String,
    pub sha: String,
    pub repo: Option<PullRequestWireHeadRepo>,
}

impl PullRequestWireHead {
    /// The fields without a default. The others have theirs.
    pub fn new(r#ref: String, sha: String) -> Self {
        Self { r#ref, sha, repo: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestWireHeadRepo {
    pub id: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestWireBase {
    pub r#ref: String,
    pub repo: PullRequestWireHeadRepo,
}
