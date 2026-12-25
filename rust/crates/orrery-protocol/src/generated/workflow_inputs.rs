//! Generated from packages/protocol/src/workflow-inputs.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde_json::Value;

pub const WORKFLOWS_VALIDATE_INPUTS_METHOD: &str = "workflows.validateInputs";

/// One problem with one field. The message says what is wrong, never what the value was.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationIssueView {
    pub path: String,
    pub message: String,
}

/// `ok` means no errors; warnings never block a launch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationResultView {
    pub ok: bool,
    pub errors: Vec<ValidationIssueView>,
    pub warnings: Vec<ValidationIssueView>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowInputDeclarationView {
    pub r#type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "orrery_schema::types::present"
    )]
    pub default: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nullable: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sensitive: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#enum: Option<Vec<WorkflowInputDeclarationViewEnum>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_length: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_length: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minimum: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maximum: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub items: Option<Box<WorkflowInputDeclarationView>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_items: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_items: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub properties: Option<IndexMap<String, WorkflowInputDeclarationView>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub additional_properties: Option<bool>,
    /// The keys the schema does not name.
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

impl WorkflowInputDeclarationView {
    /// The fields without a default. The others have theirs.
    pub fn new(r#type: String) -> Self {
        Self {
            r#type,
            description: None,
            required: None,
            default: None,
            nullable: None,
            sensitive: None,
            r#enum: None,
            min_length: None,
            max_length: None,
            pattern: None,
            minimum: None,
            maximum: None,
            items: None,
            min_items: None,
            max_items: None,
            properties: None,
            additional_properties: None,
            extra: IndexMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkflowInputSchemaView {
    pub fields: IndexMap<String, WorkflowInputDeclarationView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unknown: Option<String>,
    /// The keys the schema does not name.
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

impl WorkflowInputSchemaView {
    /// The fields without a default. The others have theirs.
    pub fn new(fields: IndexMap<String, WorkflowInputDeclarationView>) -> Self {
        Self {
            fields,
            unknown: None,
            extra: IndexMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowsValidateInputsParams {
    /// A registered workflow's id.
    pub workflow_id: String,
    /// The version to check: one kept in the workflow-version store, or the one on disk. Absent
    /// means the one a launch without a version would start on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The launch vars a client would start with. Absent means none.
    pub vars: IndexMap<String, Value>,
}

impl WorkflowsValidateInputsParams {
    /// The fields without a default. The others have theirs.
    pub fn new(workflow_id: String) -> Self {
        Self {
            workflow_id,
            version: None,
            vars: IndexMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowsValidateInputsResult {
    pub workflow_id: String,
    /// The version that was checked; pass it to the launch as `workflowVersion`.
    pub version: String,
    /// Opaque content digest of that definition; pass it to the launch as `expectedWorkflowRevision`.
    pub revision: String,
    pub validation: ValidationResultView,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum WorkflowInputDeclarationViewEnum {
    String(String),
    Number(f64),
    Boolean(bool),
}

impl<'de> Deserialize<'de> for WorkflowInputDeclarationViewEnum {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string() {
            return types::read(value).map(Self::String);
        }
        if value.is_number() {
            return types::read(value).map(Self::Number);
        }
        if value.is_boolean() {
            return types::read(value).map(Self::Boolean);
        }
        Err(types::no_variant("WorkflowInputDeclarationViewEnum"))
    }
}

/// `ValidationIssueSchema`
pub static VALIDATION_ISSUE_SCHEMA: Schema = Schema::at(&super::GRAPH, 618);
/// `ValidationResultSchema`
pub static VALIDATION_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 620);
/// `WorkflowInputDeclarationViewSchema`
pub static WORKFLOW_INPUT_DECLARATION_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 621);
/// `WorkflowInputSchemaViewSchema`
pub static WORKFLOW_INPUT_SCHEMA_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 623);
/// `WorkflowsValidateInputsParamsSchema`
pub static WORKFLOWS_VALIDATE_INPUTS_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 624);
/// `WorkflowsValidateInputsResultSchema`
pub static WORKFLOWS_VALIDATE_INPUTS_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 625);
orrery_schema::parsed!(ValidationIssueView, VALIDATION_ISSUE_SCHEMA);
orrery_schema::parsed!(ValidationResultView, VALIDATION_RESULT_SCHEMA);
orrery_schema::parsed!(WorkflowInputDeclarationView, WORKFLOW_INPUT_DECLARATION_VIEW_SCHEMA);
orrery_schema::parsed!(WorkflowInputSchemaView, WORKFLOW_INPUT_SCHEMA_VIEW_SCHEMA);
orrery_schema::parsed!(WorkflowsValidateInputsParams, WORKFLOWS_VALIDATE_INPUTS_PARAMS_SCHEMA);
orrery_schema::parsed!(WorkflowsValidateInputsResult, WORKFLOWS_VALIDATE_INPUTS_RESULT_SCHEMA);
