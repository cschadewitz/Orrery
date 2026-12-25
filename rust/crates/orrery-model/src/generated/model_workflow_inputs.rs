//! Generated from packages/core/src/model/workflow-inputs.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde_json::Value;

/// `secret` (#363): the value is the id of an entry in `orrery.config.yaml`'s `secrets`, never the
/// credential. A step hands it to its agent only as an environment variable (`secretEnv`), read
/// on the agent's host at session open under the run owner's grant; it never reaches a prompt.
pub const WORKFLOW_INPUT_TYPES: &[&str] = &["string", "number", "integer", "boolean", "object", "array", "secret"];

orrery_schema::string_enum! {
    /// What happens to a launch var that is neither declared nor one of the workflow's own `vars`.
    /// `allow` (the default) passes it through silently - a child run inherits every var of its
    /// parent, so anything stricter has to be asked for. `warn` passes it through with a warning;
    /// `reject` refuses the launch.
    pub enum WorkflowInputUnknownPolicy {
        Allow = "allow",
        Warn = "warn",
        Reject = "reject",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum EnumValue {
    String(String),
    Number(f64),
    Boolean(bool),
}

impl<'de> Deserialize<'de> for EnumValue {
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
        Err(types::no_variant("EnumValue"))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowInputDeclaration {
    pub r#type: WorkflowInputDeclarationType,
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
    pub r#enum: Option<Vec<EnumValue>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_length: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_length: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minimum: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maximum: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub items: Option<Box<WorkflowInputDeclaration>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_items: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_items: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub properties: Option<IndexMap<String, WorkflowInputDeclaration>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub additional_properties: Option<bool>,
}

impl WorkflowInputDeclaration {
    /// The fields without a default. The others have theirs.
    pub fn new(r#type: WorkflowInputDeclarationType) -> Self {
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
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkflowInputSchema {
    pub fields: IndexMap<String, WorkflowInputDeclaration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unknown: Option<WorkflowInputUnknownPolicy>,
}

impl WorkflowInputSchema {
    /// The fields without a default. The others have theirs.
    pub fn new(fields: IndexMap<String, WorkflowInputDeclaration>) -> Self {
        Self { fields, unknown: None }
    }
}

orrery_schema::string_enum! {
    pub enum WorkflowInputDeclarationType {
        String = "string",
        Number = "number",
        Integer = "integer",
        Boolean = "boolean",
        Object = "object",
        Array = "array",
        Secret = "secret",
    }
}

/// `WorkflowInputUnknownPolicySchema`
pub static WORKFLOW_INPUT_UNKNOWN_POLICY_SCHEMA: Schema = Schema::at(&super::GRAPH, 1627);
/// `count`
pub static COUNT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1628);
/// `EnumValueSchema`
pub static ENUM_VALUE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1629);
/// `DeclarationShape`
pub static DECLARATION_SHAPE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1630);
/// `WorkflowInputDeclarationSchema`
pub static WORKFLOW_INPUT_DECLARATION_SCHEMA: Schema = Schema::at(&super::GRAPH, 1630);
/// `WorkflowInputSchemaSchema`
pub static WORKFLOW_INPUT_SCHEMA_SCHEMA: Schema = Schema::at(&super::GRAPH, 1633);
orrery_schema::parsed!(EnumValue, ENUM_VALUE_SCHEMA);
orrery_schema::parsed!(WorkflowInputSchema, WORKFLOW_INPUT_SCHEMA_SCHEMA);
