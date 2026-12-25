//! Generated from packages/integrations/src/github/read-client.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde_json::Value;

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

/// An issue as every issue route renders it. A pull request is listed as an issue too, with
/// `pull_request`. The summaries, `parent_issue_url`, `type` and `issue_field_values` are missing on a
/// server that does not have the feature, which is not the same as none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueWire {
    pub id: i64,
    pub node_id: String,
    pub number: i64,
    pub title: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "orrery_js::double_option::deserialize"
    )]
    pub body: Option<Option<String>>,
    pub state: IssueWireState,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "orrery_js::double_option::deserialize"
    )]
    pub state_reason: Option<Option<String>>,
    pub labels: Vec<IssueWireLabels>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "orrery_js::double_option::deserialize"
    )]
    pub assignees: Option<Option<Vec<AccountWire>>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "orrery_js::double_option::deserialize"
    )]
    pub milestone: Option<Option<IssueWireMilestone>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "orrery_js::double_option::deserialize"
    )]
    pub r#type: Option<Option<IssueWireType>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "orrery_js::double_option::deserialize"
    )]
    pub issue_field_values: Option<Option<Vec<Value>>>,
    pub html_url: String,
    pub repository_url: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "orrery_js::double_option::deserialize"
    )]
    pub parent_issue_url: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue_dependencies_summary: Option<IssueWireIssueDependenciesSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sub_issues_summary: Option<IssueWireSubIssuesSummary>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "orrery_schema::types::present"
    )]
    pub pull_request: Option<Value>,
    pub created_at: String,
    pub updated_at: String,
}

impl IssueWire {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: i64,
        node_id: String,
        number: i64,
        title: String,
        state: IssueWireState,
        labels: Vec<IssueWireLabels>,
        html_url: String,
        repository_url: String,
        created_at: String,
        updated_at: String,
    ) -> Self {
        Self {
            id,
            node_id,
            number,
            title,
            body: None,
            state,
            state_reason: None,
            labels,
            assignees: None,
            milestone: None,
            r#type: None,
            issue_field_values: None,
            html_url,
            repository_url,
            parent_issue_url: None,
            issue_dependencies_summary: None,
            sub_issues_summary: None,
            pull_request: None,
            created_at,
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

orrery_schema::string_enum! {
    pub enum IssueWireState {
        Open = "open",
        Closed = "closed",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum IssueWireLabels {
    String(String),
    Name(IssueWireLabelsName),
}

impl<'de> Deserialize<'de> for IssueWireLabels {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string() {
            return types::read(value).map(Self::String);
        }
        if types::only(&value, &["name"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Name(inner));
        }
        Err(types::no_variant("IssueWireLabels"))
    }
}

impl From<IssueWireLabelsName> for IssueWireLabels {
    fn from(value: IssueWireLabelsName) -> Self {
        Self::Name(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueWireLabelsName {
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueWireMilestone {
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueWireType {
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueWireIssueDependenciesSummary {
    pub total_blocked_by: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueWireSubIssuesSummary {
    pub total: i64,
}

/// `Id`
pub static ID_SCHEMA: Schema = Schema::at(&orrery_model::generated::GRAPH, 1324);
/// `Text`
pub static TEXT_SCHEMA: Schema = Schema::at(&super::GRAPH, 59);
/// `Time`
pub static TIME_SCHEMA: Schema = Schema::at(&super::GRAPH, 60);
/// `AccountWire`
pub static ACCOUNT_WIRE_SCHEMA: Schema = Schema::at(&super::GRAPH, 63);
/// `RepositoryWire`
pub static REPOSITORY_WIRE_SCHEMA: Schema = Schema::at(&super::GRAPH, 66);
/// `LabelWire`
pub static LABEL_WIRE_SCHEMA: Schema = Schema::at(&super::GRAPH, 67);
/// `PullRequestWire`
pub static PULL_REQUEST_WIRE_SCHEMA: Schema = Schema::at(&super::GRAPH, 78);
/// `ReviewWire`
pub static REVIEW_WIRE_SCHEMA: Schema = Schema::at(&super::GRAPH, 82);
/// `ReviewCommentWire`
pub static REVIEW_COMMENT_WIRE_SCHEMA: Schema = Schema::at(&super::GRAPH, 84);
/// `IssueCommentWire`
pub static ISSUE_COMMENT_WIRE_SCHEMA: Schema = Schema::at(&super::GRAPH, 86);
/// `Count`
pub static COUNT_SCHEMA: Schema = Schema::at(&super::GRAPH, 87);
/// `IssueWire`
pub static ISSUE_WIRE_SCHEMA: Schema = Schema::at(&super::GRAPH, 117);
orrery_schema::parsed!(AccountWire, ACCOUNT_WIRE_SCHEMA);
orrery_schema::parsed!(RepositoryWire, REPOSITORY_WIRE_SCHEMA);
orrery_schema::parsed!(LabelWire, LABEL_WIRE_SCHEMA);
orrery_schema::parsed!(PullRequestWire, PULL_REQUEST_WIRE_SCHEMA);
orrery_schema::parsed!(ReviewWire, REVIEW_WIRE_SCHEMA);
orrery_schema::parsed!(ReviewCommentWire, REVIEW_COMMENT_WIRE_SCHEMA);
orrery_schema::parsed!(IssueCommentWire, ISSUE_COMMENT_WIRE_SCHEMA);
orrery_schema::parsed!(IssueWire, ISSUE_WIRE_SCHEMA);
