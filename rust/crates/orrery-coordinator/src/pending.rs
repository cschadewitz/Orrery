//! Types that other pieces generate or port, under their own names, until they land. When a real one
//! does, its stand-in goes and the name is re-exported from there.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::Permission;
use orrery_base::{JsonObject, Result, json};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_protocol::{CLIENT_PROTOCOL, OperatorCollection, OperatorDiscovery, ProtocolVersion};

/// ENGINE, `orrery_run::orchestrator`: opens an agent session, whichever driver runs the agent.
#[async_trait(?Send)]
pub trait SessionFactory {
    async fn open(&self, options: OpenSessionOptions) -> Result<Rc<dyn AgentSession>>;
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

/// SERVER, packages/protocol/src/version.ts: how a daemon that answered `hello` relates to a client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtocolRelation {
    Current,
    Previous,
}

/// SERVER, packages/protocol/src/version.ts: `daemonRelation(daemon)`, with this build's own window
/// (no previous protocol).
pub(crate) fn daemon_relation(daemon: &ProtocolVersion) -> Option<ProtocolRelation> {
    let compatible = CLIENT_PROTOCOL.major == daemon.major && daemon.minor >= CLIENT_PROTOCOL.minor;
    compatible.then_some(ProtocolRelation::Current)
}

/// SERVER, packages/protocol/src/version.ts.
pub(crate) fn format_protocol_version(version: &ProtocolVersion) -> String {
    format!("{}.{}", version.major, version.minor)
}

/// SERVER, packages/protocol/src/version.ts: what a client puts in `hello`.
pub(crate) fn hello_offer() -> JsonObject {
    crate::value::object(json!({ "protocol": CLIENT_PROTOCOL }))
}

/// SERVER, packages/protocol/src/operator-reads.ts: what a discovering client may call.
pub(crate) fn discovered_operations(discovery: &OperatorDiscovery) -> &[String] {
    discovery.all_operations.as_ref().unwrap_or(&discovery.operations)
}

/// SERVER, packages/daemon/src/operator-read-model.ts: the permission each operator collection needs
/// (`OPERATOR_COLLECTION_PERMISSIONS`).
pub(crate) fn operator_collection_permission(collection: OperatorCollection) -> Permission {
    match collection {
        OperatorCollection::Runs
        | OperatorCollection::Steps
        | OperatorCollection::Children
        | OperatorCollection::Events
        | OperatorCollection::Inputs
        | OperatorCollection::Provenance => Permission::RunsRead,
        OperatorCollection::Artifacts => Permission::ArtifactsRead,
        OperatorCollection::Workflows | OperatorCollection::Graph => Permission::WorkflowsRead,
        OperatorCollection::Choices => Permission::ConfigRead,
        OperatorCollection::Agents => Permission::AgentsRead,
        OperatorCollection::Requests
        | OperatorCollection::Items
        | OperatorCollection::Plans
        | OperatorCollection::PlanItems
        | OperatorCollection::Schedule => Permission::PlanRead,
    }
}
