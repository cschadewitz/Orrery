//! What a coordinator's call may be made with: the reads and the actions, each at most.

use orrery_auth::Permission;
use orrery_auth::operations::operation;
use orrery_protocol::{OPERATOR_TOOLS, OperatorCollection, OperatorToolDefinition, OperatorToolEffect};

use crate::pending::operator_collection_permission;

/// The permissions a coordinator's read runs with, at most (intersected with the person's): runs,
/// artifacts, workflows, plans and agents, and the person's own views as a proposer reads them
/// (`ui.read`, #1974: the catalog, validation, their views and the comments on them, listed by
/// discovery only with `agent-ui` on). No configuration, secrets, memory, telemetry or maintenance,
/// no view's data (`ui.data.read`) and no decision about a view (`ui.manage`), and nothing that
/// starts, controls or answers.
pub const COORDINATOR_READ_PERMISSIONS: &[Permission] = &[
    Permission::RunsRead,
    Permission::ArtifactsRead,
    Permission::WorkflowsRead,
    Permission::PlanRead,
    Permission::AgentsRead,
    Permission::UiRead,
];

/// A coordinator thread's own participation in peer collaboration (#1890): `peers.participate`, with
/// which its reads read only the thread's own inbox and its approved actions join and send as the
/// thread. Within both the reads (narrowed to it) and the actions; nothing else asks for it.
pub const COORDINATOR_PEER_PERMISSIONS: &[Permission] = &[Permission::PeersParticipate];

/// Every grant a scoped read may add: what the gateway's offer-time discovery is made with.
pub const COORDINATOR_SCOPED_READ_GRANTS: &[Permission] = &[Permission::ConfigRead, Permission::RunsStart];

/// The reads a coordinator makes with one of the person's own grants beyond
/// [`COORDINATOR_READ_PERMISSIONS`] (#1875), each for that read alone: the person's current credential
/// must hold the grant, and the read runs narrowed to the coordinator's reads plus exactly that grant.
/// Each is a pure read of identifiers the person could read themselves:
///
/// - `get_configuration_status` (`operator.config`, `config.read`): the active and saved configuration
///   generation and revision ids and their state. Never configuration bodies or secrets.
/// - `list_launch_choices` (`operator.page` of `choices`, `config.read`): the declared agent, model,
///   role, template and template-pack ids, and the item workflows the person may read. Never a
///   command, host, prompt or environment value.
/// - `preflight_launch` (`operator.preflight`, `runs.start`): side-effect free validation (it captures
///   and validates, never admits, provisions, contacts an agent or checks out a ref) that answers the
///   guards `start_workflow` and `submit_request` take. Run without `config.read`, so the resolved
///   step selections (agents, MCP servers, skills) are left out, as for any caller without it.
/// - `get_admission` (`operator.admission`, `runs.start`): the person's own admission receipt by id
///   (another principal's answers as missing); a checkpoint attempt's is refused.
/// - `get_workflow_draft` (`workflowDrafts.get`, `config.read`): only the draft an approval in this
///   thread covers (#1891), and only while it is still that draft and the person's own.
///
/// `get_daemon_resources` (`operator.hostResources`, `host.telemetry.read`) is not among them, and
/// stays unoffered: it answers the daemon machine's host and boot identity and its processor, memory,
/// swap and storage, which are host details outside every read the coordinator makes for the person.
///
/// These reads are made on this daemon only: a linked daemon's coordinator credential is bounded by
/// that daemon's own guard and the strict reads ([`within_coordinator_reads`]).
fn scoped_read(method: &str, collection: Option<&str>) -> &'static [Permission] {
    match (method, collection) {
        ("operator.config" | "workflowDrafts.get", None) | ("operator.page", Some("choices")) => {
            &[Permission::ConfigRead]
        }
        ("operator.preflight" | "operator.admission", None) => &[Permission::RunsStart],
        _ => &[],
    }
}

/// The reads the coordinator never offers, and why: shown nowhere, kept for the record and the tests.
pub const COORDINATOR_WITHHELD_READS: &[(&str, &str)] = &[(
    "get_daemon_resources",
    "answers the daemon machine's host and boot identity and its processor, memory, swap and storage: host telemetry outside the coordinator's reads",
)];

/// The grants a read of `method` (a page read of `collection`) adds to the coordinator's narrowed
/// reads; for `operator.discover`, every one of them (the gateway's offer-time discovery). Empty for
/// any other read.
pub fn coordinator_read_grants(method: &str, collection: Option<&str>) -> &'static [Permission] {
    if method == "operator.discover" {
        return COORDINATOR_SCOPED_READ_GRANTS;
    }
    scoped_read(method, collection)
}

/// What a coordinator action may need beyond the reads, at most: start, control and answer, the
/// plan write a Request needs, and proposing a view (`ui.propose`, #1974: `ui.views.save` alone,
/// recorded as an agent's whatever the approver holds). Never configuration, standing grants,
/// secrets, memory, maintenance, or a person's decision about a view (`ui.manage`).
pub const COORDINATOR_ACTION_PERMISSIONS: &[Permission] = &[
    Permission::RunsStart,
    Permission::RunsControl,
    Permission::InputsAnswer,
    Permission::PlanWrite,
    Permission::UiPropose,
];

/// The only methods a coordinator action may reach with the configuration grants (`config.read`,
/// `config.write`), which are the only grants that cover workflow drafts today: the person's own
/// draft, read, made, opened, edited, reviewed, dry-run and discarded (#1891), and published as an
/// always-asked action on its reviewed diff (#1892). Never delete or rename a workflow, and never any
/// other configuration method.
pub const COORDINATOR_DRAFT_METHODS: &[&str] = &[
    "workflowDrafts.get",
    "workflowDrafts.publish",
    "workflowDrafts.create",
    "workflowDrafts.open",
    "workflowDrafts.apply",
    "workflowDrafts.review",
    "workflowDrafts.dryRun",
    "workflowDrafts.discard",
];
const COORDINATOR_DRAFT_PERMISSIONS: &[Permission] = &[Permission::ConfigRead, Permission::ConfigWrite];

/// The draft methods that honour a covered call's effect-boundary check (`CoordinatorDraftCheck`):
/// the execute path refuses the check on any other method, so a covered call is never made unbound.
pub const COORDINATOR_DRAFT_BOUND_METHODS: &[&str] = &[
    "workflowDrafts.create",
    "workflowDrafts.open",
    "workflowDrafts.apply",
    "workflowDrafts.review",
    "workflowDrafts.dryRun",
    "workflowDrafts.discard",
    "workflowDrafts.publish",
];

/// The draft methods a coordinator call may never make without the effect-boundary check (#1892):
/// the execute path refuses one that carries none, so a publish is always bound to the reviewed draft.
pub const COORDINATOR_DRAFT_CHECKED_METHODS: &[&str] = &["workflowDrafts.publish"];

/// Everything `tool` needs: its method's grants, as this release defines the method, and its
/// collection's. `None` for a method this release does not know.
fn needs(tool: &OperatorToolDefinition) -> Option<impl Iterator<Item = Permission>> {
    let spec = operation(tool.method())?;
    let collection = tool.collection.map(operator_collection_permission);
    let additional = spec.additional_permissions.iter().copied();
    Some(spec.permission.into_iter().chain(additional).chain(collection))
}

/// Whether everything `tool` needs is within [`COORDINATOR_READ_PERMISSIONS`]: its method's grants (as
/// this release defines the method) and its collection's. A method this release does not know is not.
pub fn within_coordinator_reads(tool: &OperatorToolDefinition) -> bool {
    needs(tool).is_some_and(|mut needs| {
        needs.all(|permission| {
            COORDINATOR_READ_PERMISSIONS.contains(&permission) || COORDINATOR_PEER_PERMISSIONS.contains(&permission)
        })
    })
}

/// Whether everything an action's `tool` needs is within the reads and
/// [`COORDINATOR_ACTION_PERMISSIONS`], and, for a workflow draft method alone, the configuration
/// grants ([`COORDINATOR_DRAFT_METHODS`]).
pub(super) fn within_actions(tool: &OperatorToolDefinition) -> bool {
    let Some(spec) = operation(tool.method()) else {
        return false;
    };
    let draft = COORDINATOR_DRAFT_METHODS.contains(&tool.method());
    spec.permission
        .iter()
        .chain(spec.additional_permissions)
        .all(|permission| {
            COORDINATOR_READ_PERMISSIONS.contains(permission)
                || COORDINATOR_PEER_PERMISSIONS.contains(permission)
                || COORDINATOR_ACTION_PERMISSIONS.contains(permission)
                || (draft && COORDINATOR_DRAFT_PERMISSIONS.contains(permission))
        })
}

/// The grants a scoped read `tool` adds to the coordinator's reads, when everything it needs is within
/// the reads and them; `None` for any other tool.
pub(super) fn scoped_grants(tool: &OperatorToolDefinition) -> Option<&'static [Permission]> {
    if tool.effect != OperatorToolEffect::Read || within_coordinator_reads(tool) {
        return None;
    }
    let grants = coordinator_read_grants(tool.method(), tool.collection.map(OperatorCollection::as_str));
    if grants.is_empty() {
        return None;
    }
    needs(tool)?
        .all(|permission| COORDINATOR_READ_PERMISSIONS.contains(&permission) || grants.contains(&permission))
        .then_some(grants)
}

/// Whether `name` is a scoped read: only then is a scoped discovery made.
pub(super) fn is_scoped(name: &str) -> bool {
    OPERATOR_TOOLS
        .iter()
        .find(|tool| tool.name == name)
        .is_some_and(|tool| scoped_grants(tool).is_some())
}
