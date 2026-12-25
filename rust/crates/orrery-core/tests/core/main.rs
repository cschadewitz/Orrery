//! packages/core/test, one module for each file.

mod expr;
mod expr_vectors;
mod features;
#[cfg(unix)]
mod glob;
mod jsonl;
mod legacy_names;
mod template;
mod template_packs;
mod template_parser_linear;
mod template_rename_partial;
mod template_vectors;
