//! The validation runtime that behaves as Zod does, over a schema description exported from the TypeScript sources.
//!
//! Piece: SCHEMA. See rust/PORTING.md.
//!
//! - [`Schema`] is a Zod schema: `RUN_SCHEMA.safe_parse(&value)`.
//! - [`Graph`] holds one crate's schemas, as `schema-export/describe.mjs` wrote them.
//! - [`Function`] is the Rust for a function that a schema calls: a refinement, for example.
//! - [`ZodError`] has the issues, and writes them as Zod does.
//! - [`fields`] has what the bodies of those functions read a value with.
//! - [`Schema::to_json_schema`] describes a schema to others, as `z.toJSONSchema` does.
//! - [`from_json_schema`] makes a schema of JSON Schema, as `z.fromJSONSchema` does.
//! - [`types`] is what the generated types are made with.

pub mod fields;
mod formats;
mod from_json_schema;
mod function;
mod graph;
mod issue;
mod json_schema;
mod run;
mod table;
pub mod types;

pub use from_json_schema::from_json_schema;
pub use function::{Body, Call, Function, Given, RefineCtx};
pub use graph::{Absent, Check, Format, Graph, Keys, Kind, Message, Node, Object, Rest, Rule, Schema};
pub use issue::{Detail, Issue, Segment, ZodError, dot_path};
pub use json_schema::Io;
pub use table::{Parse, SchemaTable};

/// Runs one level of a recursion that follows a schema's or a value's nesting. An agent may write the value and a
/// workflow's author the schema, so neither may be what ends the daemon.
fn with_stack<T>(level: impl FnOnce() -> T) -> T {
    stacker::maybe_grow(128 * 1024, 2 * 1024 * 1024, level)
}
