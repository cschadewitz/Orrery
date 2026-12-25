//! Generated from packages/core/src/hooks/scope.ts by rust/schema-export. Do not edit.

use orrery_schema::SchemaTable;

/// Where a hook is declared, in the order their hooks run.
pub const HOOK_SCOPES: &[&str] = &["daemon", "workflow", "node"];

/// `HOOK_LIST_SCHEMAS`
pub static HOOK_LIST_SCHEMAS: SchemaTable = SchemaTable::new(&[
    ("daemon", &super::GRAPH, 1257),
    ("workflow", &super::GRAPH, 1258),
    ("node", &super::GRAPH, 1259),
]);
