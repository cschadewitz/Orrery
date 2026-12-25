//! Generated from packages/store/src/execution-store.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionSensitivity {
    pub sensitive_names: Vec<String>,
    pub secrets: Vec<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionInputs {
    pub sensitive_names: Vec<String>,
    pub secrets: Vec<Value>,
    pub run_id: String,
    pub workflow_id: String,
    pub workflow_version: String,
    pub vars: IndexMap<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sensitivity_refs: Option<Vec<String>>,
    /// The turn limit the run was admitted with, or inherited (#2443): `max` turns counted under
    /// `countRunId` (a checkpoint attempt goes on with its source's count), in the tree whose root is
    /// `treeRunId`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_limit: Option<ExecutionInputsTurnLimit>,
}

impl ExecutionInputs {
    /// The fields without a default. The others have theirs.
    pub fn new(
        sensitive_names: Vec<String>,
        secrets: Vec<Value>,
        run_id: String,
        workflow_id: String,
        workflow_version: String,
        vars: IndexMap<String, Value>,
    ) -> Self {
        Self {
            sensitive_names,
            secrets,
            run_id,
            workflow_id,
            workflow_version,
            vars,
            sensitivity_refs: None,
            turn_limit: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Overlay {
    pub sensitive_names: Vec<String>,
    pub secrets: Vec<Value>,
    pub run_id: String,
    pub r#ref: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Payload {
    pub run_id: String,
    pub r#type: String,
    pub payload: IndexMap<String, Value>,
    pub sensitivity_refs: Vec<String>,
}

impl Payload {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String, r#type: String, payload: IndexMap<String, Value>) -> Self {
        Self {
            run_id,
            r#type,
            payload,
            sensitivity_refs: Vec::new(),
        }
    }
}

/// The turn limit the run was admitted with, or inherited (#2443): `max` turns counted under
/// `countRunId` (a checkpoint attempt goes on with its source's count), in the tree whose root is
/// `treeRunId`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionInputsTurnLimit {
    pub max: i64,
    pub count_run_id: String,
    pub tree_run_id: String,
}

/// `SensitivitySchema`
pub static SENSITIVITY_SCHEMA: Schema = Schema::at(&super::GRAPH, 44);
/// `ExecutionInputsSchema`
pub static EXECUTION_INPUTS_SCHEMA: Schema = Schema::at(&super::GRAPH, 49);
/// `OverlaySchema`
pub static OVERLAY_SCHEMA: Schema = Schema::at(&super::GRAPH, 50);
/// `PayloadSchema`
pub static PAYLOAD_SCHEMA: Schema = Schema::at(&super::GRAPH, 52);
orrery_schema::parsed!(ExecutionSensitivity, SENSITIVITY_SCHEMA);
orrery_schema::parsed!(ExecutionInputs, EXECUTION_INPUTS_SCHEMA);
orrery_schema::parsed!(Overlay, OVERLAY_SCHEMA);
orrery_schema::parsed!(Payload, PAYLOAD_SCHEMA);
