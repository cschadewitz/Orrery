//! Pure domain logic: events, expressions, templates, workflows, planning, hooks, peers, memory and evals.
//!
//! Piece: CORE. See rust/PORTING.md.
pub mod coordinator;

pub mod canonical_json;

pub use canonical_json::{canonical_json, canonical_json_unbounded};
