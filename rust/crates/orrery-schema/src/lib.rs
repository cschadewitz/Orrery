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
//! - [`types`] is what the generated types are made with.

pub mod fields;
mod function;
mod graph;
mod issue;
mod json_schema;
mod run;
mod table;
pub mod types;

pub use function::{Body, Call, Function, Given, RefineCtx};
pub use graph::{Absent, Check, Graph, Keys, Kind, Message, Node, Object, Rest, Rule, Schema};
pub use issue::{Detail, Issue, Segment, ZodError, dot_path};
pub use json_schema::Io;
pub use table::{Parse, SchemaTable};
