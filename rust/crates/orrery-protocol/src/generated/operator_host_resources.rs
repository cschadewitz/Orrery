//! Generated from packages/protocol/src/operator-host-resources.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

use super::host_resources::HostResourceSnapshot;
use super::operator_reads::OperatorTarget;

pub const OPERATOR_HOST_RESOURCES_METHOD: &str = "operator.hostResources";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperatorHostResourcesParams {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
}

pub type OperatorHostResourcesResult = HostResourceSnapshot;

/// `OperatorHostResourcesParamsSchema`
pub static OPERATOR_HOST_RESOURCES_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2219);
/// `OperatorHostResourcesResultSchema`
pub static OPERATOR_HOST_RESOURCES_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2220);
orrery_schema::parsed!(OperatorHostResourcesParams, OPERATOR_HOST_RESOURCES_PARAMS_SCHEMA);
