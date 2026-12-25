//! Domain types generated from packages/core's schemas (and the store's), with their hand-written refinements.
//!
//! Piece: SCHEMA. See rust/PORTING.md.

pub mod command_words;
#[rustfmt::skip]
#[allow(clippy::large_enum_variant, clippy::doc_lazy_continuation, clippy::doc_overindented_list_items, clippy::doc_markdown)]
pub mod generated;
pub mod js;
pub mod permission;
pub mod permission_types;

pub use generated::*;
