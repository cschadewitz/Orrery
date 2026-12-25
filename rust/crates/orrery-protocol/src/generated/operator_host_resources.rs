//! Generated from packages/protocol/src/operator-host-resources.ts by rust/schema-export. Do not edit.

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
