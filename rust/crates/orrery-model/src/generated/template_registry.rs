//! Generated from packages/core/src/template/registry.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptTemplate {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub version: String,
    pub requires: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub produces: Option<String>,
    pub body: String,
    pub meta: IndexMap<String, Value>,
}

impl PromptTemplate {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, body: String) -> Self {
        Self {
            id,
            name: None,
            description: None,
            version: "1".to_owned(),
            requires: Vec::new(),
            produces: None,
            body,
            meta: IndexMap::new(),
        }
    }
}

/// `PromptTemplateSchema`
pub static PROMPT_TEMPLATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2355);
orrery_schema::parsed!(PromptTemplate, PROMPT_TEMPLATE_SCHEMA);
