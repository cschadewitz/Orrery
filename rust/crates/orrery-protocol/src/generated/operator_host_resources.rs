//! Generated from packages/protocol/src/operator-host-resources.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

use super::host_resources::HostResourceSnapshot;
use super::operator_reads::OperatorTarget;
use super::version::ProtocolVersion;

pub const OPERATOR_HOST_RESOURCES_METHOD: &str = "operator.hostResources";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperatorHostResourcesParams {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    /// Protocol 2.200: the protocol this client reads the snapshot in. A client that does not say, or
    /// says an earlier one, gets a Windows or macOS daemon's CPU and memory as unsupported
    /// (`hostResourcesForReader`). A daemon without the parameter refuses it, so a client sends it only
    /// to one that lists this method in `hostReadingMethods` (`takesHostReader`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<ProtocolVersion>,
}

impl OperatorHostResourcesParams {
    /// The fields without a default. The others have theirs.
    pub fn new(target: OperatorTarget) -> Self {
        Self { target, protocol: None }
    }
}

pub type OperatorHostResourcesResult = HostResourceSnapshot;

/// `OperatorHostResourcesParamsSchema`
pub static OPERATOR_HOST_RESOURCES_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2246);
/// `OperatorHostResourcesResultSchema`
pub static OPERATOR_HOST_RESOURCES_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2247);
orrery_schema::parsed!(OperatorHostResourcesParams, OPERATOR_HOST_RESOURCES_PARAMS_SCHEMA);
