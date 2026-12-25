//! Types that other pieces generate or port, under their own names, until they land. When a real one
//! does, its stand-in goes and the name is re-exported from there.

use orrery_auth::Permission;
use orrery_protocol::OperatorCollection;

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
