//! Schemas that code picks by a name it has at run time.

use orrery_js::json::Value;

use crate::graph::{Graph, Schema};
use crate::issue::ZodError;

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

/// A generated type that has a schema of its own: `Run::parse(&value)?`.
pub trait Parse: Sized {
    /// The value as this type, if its schema accepts it.
    fn parse(value: &Value) -> Result<Self, ZodError>;
}

/// Connects a generated type to its schema.
#[macro_export]
macro_rules! parsed {
    ($type:ident, $schema:ident) => {
        impl $crate::Parse for $type {
            fn parse(value: &::serde_json::Value) -> ::std::result::Result<Self, $crate::ZodError> {
                $schema.read(value)
            }
        }
    };
}
