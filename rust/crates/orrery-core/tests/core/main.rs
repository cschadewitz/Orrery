//! packages/core/test, one module for each file.

mod capabilities;
mod event_payload;
mod events;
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
mod template;
mod template_packs;
mod template_parser_linear;
mod template_rename_partial;
mod template_vectors;
