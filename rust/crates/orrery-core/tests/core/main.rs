//! packages/core/test, one module for each file.

mod expr;
mod features;
#[cfg(unix)]
mod glob;
mod jsonl;
mod legacy_names;
mod peers_collaboration;
mod peers_contract;
mod peers_reducer;
mod peers_vectors;
mod template;
mod template_packs;
mod template_parser_linear;
mod template_rename_partial;
