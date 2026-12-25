//! Types that other pieces generate or port, under their own names, until they land. When a real one
//! does, its stand-in goes and the name is re-exported from there.

use indexmap::IndexMap;
use orrery_base::{Json, JsonObject};
use orrery_model::coordinator_types::CoordinatorVia;
use serde::{Deserialize, Serialize};

pub use orrery_store::OrreryEvent;

use crate::value::{get, text};

/// SCHEMA, packages/core/src/events/events.ts: the verified server-side actor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MutationActor {
    pub principal_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<ActorVia>,
}

/// SCHEMA, packages/core/src/model/actor-via.ts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ActorVia {
    Hook { hook: String, delivery: String },
    Coordinator(CoordinatorVia),
}

/// SCHEMA, packages/protocol/src/operator-reads.ts: the store a daemon serves.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OperatorTarget {
    pub workspace_id: String,
    pub instance_id: String,
}

/// SCHEMA: a protocol version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolVersion {
    pub major: i64,
    pub minor: i64,
}

/// SCHEMA, packages/protocol/src/operator-reads.ts: what a principal may call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorDiscovery {
    pub target: OperatorTarget,
    pub protocol: ProtocolVersion,
    pub orrery_version: String,
    pub principal_id: String,
    pub authentication: String,
    pub scope: Json,
    pub operations: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub all_operations: Option<Vec<String>>,
    pub collections: Vec<String>,
    pub as_of: String,
    #[serde(flatten)]
    pub rest: IndexMap<String, Json>,
}

/// SCHEMA: `discoveredOperations`.
pub fn discovered_operations(discovery: &OperatorDiscovery) -> &[String] {
    discovery.all_operations.as_deref().unwrap_or(&discovery.operations)
}

/// SCHEMA, packages/protocol/src/coordinator.ts: a tool as `coordinator.tools.list` shows it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorToolView {
    pub name: String,
    pub description: String,
    pub effect: OperatorToolEffect,
    pub input_schema: JsonObject,
}

/// SCHEMA, packages/protocol/src/operator-tools.ts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OperatorToolEffect {
    Read,
    Message,
    Mutate,
    Run,
}

impl OperatorToolEffect {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Message => "message",
            Self::Mutate => "mutate",
            Self::Run => "run",
        }
    }
}

/// SCHEMA, packages/protocol/src/operator-tools.ts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperatorToolApproval {
    Auto,
    Ask,
    AskAlways,
}

/// SCHEMA, packages/protocol/src/operator-tools.ts: a workflow draft tool's place in the draft's one
/// approval.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperatorToolDraftApproval {
    Grants,
    Covered,
}

/// SCHEMA, packages/protocol/src/workflow-drafts.ts: the files a publish writes besides the workflow.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowDraftWrites {
    pub path: String,
    pub templates: Vec<WorkflowDraftTemplateWrite>,
    pub layout: WorkflowDraftLayoutWrite,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowDraftTemplateWrite {
    pub id: String,
    pub path: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowDraftLayoutWrite {
    pub path: String,
    /// `null`: there is none now.
    pub before: Option<String>,
    pub after: String,
}

/// SCHEMA, packages/protocol/src/coordinator.ts: the review a publish action carries.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CoordinatorReviewedPublish {
    pub workflow_id: String,
    pub revision: i64,
    pub draft_created_at: String,
    pub base_version: String,
    pub next_version: String,
    pub base_text: String,
    pub text: String,
    pub review_token: String,
    pub writes: WorkflowDraftWrites,
}

/// SCHEMA, packages/protocol/src/coordinator.ts: what a `propose_ui_view` action proposes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CoordinatorProposedView {
    pub kind: CoordinatorProposedViewKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<i64>,
    pub title: String,
    pub sources: Vec<CoordinatorProposedViewSource>,
    pub notes: i64,
    pub components: i64,
    pub addresses: i64,
    pub spec_bytes: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CoordinatorProposedViewKind {
    New,
    Revision,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoordinatorProposedViewSource {
    pub source: String,
    pub permission: String,
}

/// SCHEMA, packages/protocol/src/coordinator.ts.
pub const COORDINATOR_PUBLISH_TEMPLATES_MAX: usize = 16;
pub const COORDINATOR_REVIEWED_KEY: &str = "reviewed";
pub const COORDINATOR_PROPOSED_VIEW_KEY: &str = "proposed";

/// What the stand-in for a run-log event answers, as the generated type will.
pub(crate) trait RunLogEvent {
    fn seq(&self) -> i64;
    fn r#type(&self) -> &str;
    fn payload(&self) -> &Json;
}

impl RunLogEvent for OrreryEvent {
    fn seq(&self) -> i64 {
        get(&self.0, "seq").and_then(Json::as_i64).unwrap_or_default()
    }

    fn r#type(&self) -> &str {
        text(&self.0, "type").unwrap_or_default()
    }

    fn payload(&self) -> &Json {
        get(&self.0, "payload").unwrap_or(&Json::Null)
    }
}

/// CORE and PEERS: packages/core/src/memory/{brief,search}.ts, packages/engine/src/memory/*.ts.
pub const MEMORY_BRIEF_BUDGET_TOKENS: f64 = 1500.0;
pub const MEMORY_SEARCH_LIMIT: i64 = 8;
pub const MEMORY_SEARCH_MAX_LIMIT: i64 = 20;
pub const MEMORY_SEARCH_MAX_QUERY_CHARS: usize = 500;
pub const MEMORY_PROPOSALS_PER_TURN: usize = 3;
pub const MEMORY_PROPOSAL_TEXT_CHARS: usize = 1_000;
pub const MEMORY_PROPOSAL_WHY_CHARS: usize = 500;

/// CORE, packages/core/src/memory/brief.ts: an entry a brief or a search showed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryBriefEntry {
    pub id: String,
    pub revision: String,
}

/// CORE, packages/core/src/memory/brief.ts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryBrief {
    pub text: String,
    pub hash: String,
    pub entries: Vec<MemoryBriefEntry>,
}

/// CORE, packages/core/src/memory/search.ts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemorySearchResult {
    pub text: String,
    pub entries: Vec<MemoryBriefEntry>,
    pub omitted: i64,
}

/// CORE, packages/core/src/memory/scope.ts: where a session works.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemorySessionPlace {
    pub workspace: String,
    pub repo: Option<String>,
}

/// PEERS, packages/engine/src/memory/service.ts: the `memory:` settings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemoryBriefConfig {
    pub repo: Option<String>,
    pub private_entries: Option<bool>,
    pub brief_tokens: Option<f64>,
    pub search: Option<bool>,
    pub marks: Option<bool>,
}

/// PEERS, packages/engine/src/memory/service.ts: what `briefScope` answers.
#[derive(Clone, Debug, PartialEq)]
pub struct MemoryBriefScope {
    pub place: MemorySessionPlace,
    pub allow_private: bool,
    pub budget_tokens: f64,
    pub search: bool,
    pub marks: bool,
}

/// PEERS, packages/engine/src/memory/service.ts: `briefScope`. `repoIdentity` is still to come.
pub(crate) fn brief_scope(
    workspace: &str,
    run: Option<&MemoryBriefConfig>,
    live: Option<&MemoryBriefConfig>,
    default_budget: f64,
) -> MemoryBriefScope {
    let repo = |config: Option<&MemoryBriefConfig>| config.and_then(|config| config.repo.clone());
    let both = |read: fn(&MemoryBriefConfig) -> Option<bool>| {
        run.and_then(read) == Some(true) && live.and_then(read) == Some(true)
    };
    let budget =
        |config: Option<&MemoryBriefConfig>| config.and_then(|config| config.brief_tokens).unwrap_or(default_budget);
    MemoryBriefScope {
        place: MemorySessionPlace {
            workspace: workspace.to_owned(),
            repo: repo(run).filter(|repo_| Some(repo_) == repo(live).as_ref()),
        },
        allow_private: both(|config| config.private_entries),
        budget_tokens: budget(run).min(budget(live)),
        search: both(|config| config.search),
        marks: both(|config| config.marks),
    }
}
