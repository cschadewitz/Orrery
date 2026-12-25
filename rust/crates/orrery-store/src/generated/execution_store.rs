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

/// `SensitivitySchema`
pub static SENSITIVITY_SCHEMA: Schema = Schema::at(&super::GRAPH, 44);
/// `ExecutionInputsSchema`
pub static EXECUTION_INPUTS_SCHEMA: Schema = Schema::at(&super::GRAPH, 47);
/// `OverlaySchema`
pub static OVERLAY_SCHEMA: Schema = Schema::at(&super::GRAPH, 48);
/// `PayloadSchema`
pub static PAYLOAD_SCHEMA: Schema = Schema::at(&super::GRAPH, 50);
orrery_schema::parsed!(ExecutionSensitivity, SENSITIVITY_SCHEMA);
orrery_schema::parsed!(ExecutionInputs, EXECUTION_INPUTS_SCHEMA);
orrery_schema::parsed!(Overlay, OVERLAY_SCHEMA);
orrery_schema::parsed!(Payload, PAYLOAD_SCHEMA);
