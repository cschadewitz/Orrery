//! Generated from packages/engine/src/memory/memory-tools.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

use orrery_model::generated::model_memory::MemoryKind;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchArgs {
    pub query: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

impl SearchArgs {
    /// The fields without a default. The others have theirs.
    pub fn new(query: String) -> Self {
        Self { query, limit: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkArgs {
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<String>,
}

impl MarkArgs {
    /// The fields without a default. The others have theirs.
    pub fn new(label: String) -> Self {
        Self { label, line: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposeArgs {
    pub kind: MemoryKind,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
}

impl ProposeArgs {
    /// The fields without a default. The others have theirs.
    pub fn new(kind: MemoryKind, text: String) -> Self {
        Self {
            kind,
            text,
            why: None,
            topic: None,
        }
    }
}

/// `SearchArgs`
pub static SEARCH_ARGS_SCHEMA: Schema = Schema::at(&super::GRAPH, 4);
/// `MarkArgs`
pub static MARK_ARGS_SCHEMA: Schema = Schema::at(&super::GRAPH, 8);
/// `ProposeArgs`
pub static PROPOSE_ARGS_SCHEMA: Schema = Schema::at(&super::GRAPH, 13);
orrery_schema::parsed!(SearchArgs, SEARCH_ARGS_SCHEMA);
orrery_schema::parsed!(MarkArgs, MARK_ARGS_SCHEMA);
orrery_schema::parsed!(ProposeArgs, PROPOSE_ARGS_SCHEMA);
