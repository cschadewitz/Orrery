//! packages/core/test, one module for each file.

mod capabilities;
mod event_payload;
mod events;
mod captured;
mod expr;
mod expr_vectors;
mod features;
#[cfg(unix)]
mod glob;
mod jsonl;
mod legacy_names;
mod reduce;
mod reduce_vectors;
mod run_actor_365;
mod support;
mod memory_journal;
mod memory_rules;
mod peers_collaboration;
mod peers_contract;
mod peers_reducer;
mod peers_vectors;
mod template;
mod template_packs;
mod template_parser_linear;
mod template_rename_partial;
mod template_vectors;
mod ui_view_reduce;
