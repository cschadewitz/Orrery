//! Pure domain logic: events, expressions, templates, workflows, planning, hooks, peers, memory and
//! evals. No I/O beyond reading template and workflow files and the JSONL file helpers; no agent or
//! engine code.
//!
//! Piece: CORE. See rust/PORTING.md.

pub mod canonical_json;
pub mod expr;
pub mod canonical_json;
pub mod ids;
pub mod memory;
pub mod peers;
mod stand_in;
pub mod template;
pub mod ui_view;
pub mod features;
pub mod ids;
pub mod release_assets;
pub mod template;
pub mod util;

pub use canonical_json::{canonical_json, canonical_json_unbounded};
pub mod coordinator;
