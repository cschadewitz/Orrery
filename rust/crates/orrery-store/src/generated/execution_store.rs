//! Generated from packages/store/src/execution-store.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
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
