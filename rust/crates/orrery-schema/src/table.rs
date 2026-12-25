//! Schemas that code picks by a name it has at run time.

use crate::graph::{Graph, Schema};

/// A table such as `HOOK_DECISION_SCHEMAS`, with a schema for each hook event.
///
/// In a table of tables the names have `/` between them: `"operator.admitRun/params"`.
#[derive(Debug, Clone, Copy)]
pub struct SchemaTable(&'static [Entry]);

/// A name, and where its schema is.
type Entry = (&'static str, &'static Graph, u32);

impl SchemaTable {
    pub const fn new(entries: &'static [Entry]) -> Self {
        Self(entries)
    }

    pub fn get(&self, name: &str) -> Option<Schema> {
        self.iter().find(|(key, _)| *key == name).map(|(_, schema)| schema)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&'static str, Schema)> {
        self.0.iter().map(|(name, graph, id)| (*name, Schema::at(graph, *id)))
    }
}

/// Gives a generated type a `parse`, which checks a value with the type's schema and reads it.
#[macro_export]
macro_rules! parsed {
    ($type:ident, $schema:ident) => {
        impl $type {
            /// The value as this type, if its schema accepts it.
            pub fn parse(value: &::serde_json::Value) -> ::std::result::Result<Self, $crate::ZodError> {
                $schema.read(value)
            }
        }
    };
}
