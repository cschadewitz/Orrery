//! Pure domain logic: events, expressions, templates, workflows, planning, hooks, peers, memory and
//! evals. No I/O beyond reading template and workflow files and the JSONL file helpers; no agent or
//! engine code.
//!
//! Piece: CORE. See rust/PORTING.md.

pub mod canonical_json;
pub mod coordinator;
pub mod credential_text;
pub mod evals;
pub mod events;
pub mod expr;
pub use orrery_model::{config, features};
pub mod hooks;
pub mod ids;
pub mod memory;
pub mod peers;
pub mod plan;
pub mod release_assets;
pub mod template;
pub mod ui_view;
pub mod usage;
pub mod util;
pub mod workflow;

pub use canonical_json::{canonical_json, canonical_json_unbounded};
pub use events::{is_terminal, is_terminal_status};
pub use workflow::{INLINE_SEP, inline_definition, inline_workflow_definition, workflow_revision};
