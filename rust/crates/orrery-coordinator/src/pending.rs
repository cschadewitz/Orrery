//! Types that other pieces generate or port, under their own names, until they land. When a real one
//! does, its stand-in goes and the name is re-exported from there.

use orrery_auth::Permission;
use orrery_core::memory::MemorySessionPlace;
use orrery_protocol::{
    CoordinatorDaemonView, CoordinatorDaemonViewProtocol, LinkedDaemonViewLink, OperatorCollection, OperatorDiscovery,
    THIS_DAEMON_ID,
};

/// PEERS, packages/engine/src/memory/service.ts.
pub const MEMORY_PROPOSALS_PER_TURN: usize = 3;

/// PEERS, packages/engine/src/memory/service.ts: the `memory:` settings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemoryBriefConfig {
    pub repo: Option<String>,
    pub private_entries: Option<bool>,
    pub brief_tokens: Option<i64>,
    pub search: Option<bool>,
    pub marks: Option<bool>,
}

/// PEERS, packages/engine/src/memory/service.ts: what `briefScope` answers.
#[derive(Clone, Debug, PartialEq)]
pub struct MemoryBriefScope {
    pub place: MemorySessionPlace,
    pub allow_private: bool,
    pub budget_tokens: i64,
    pub search: bool,
    pub marks: bool,
}

/// PEERS, packages/engine/src/memory/service.ts: `briefScope`. `repoIdentity` is still to come.
pub(crate) fn brief_scope(
    workspace: &str,
    run: Option<&MemoryBriefConfig>,
    live: Option<&MemoryBriefConfig>,
    default_budget: i64,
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

/// SERVER, packages/protocol/src/linked-daemons.ts: this daemon's own row of `linkedDaemonsOf`, as
/// the coordinator lists it. Its tools are the caller's to fill in.
pub(crate) fn daemon_here(discovery: &OperatorDiscovery) -> CoordinatorDaemonView {
    CoordinatorDaemonView {
        id: THIS_DAEMON_ID.to_owned(),
        name: "This daemon".to_owned(),
        link: LinkedDaemonViewLink::Here,
        reachable: true,
        last_heard_at: Some(discovery.as_of.clone()),
        checked_at: Some(discovery.as_of.clone()),
        target: Some(discovery.target.clone()),
        protocol: Some(CoordinatorDaemonViewProtocol {
            major: discovery.protocol.major,
            minor: discovery.protocol.minor,
        }),
        orrery_version: Some(discovery.orrery_version.clone()),
        credential_expires_at: None,
        tools: Vec::new(),
        problem: None,
    }
}
