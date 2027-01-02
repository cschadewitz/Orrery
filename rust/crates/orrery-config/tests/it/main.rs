//! Configuration, template authoring and workflow drafts over real files.

mod config_model;
mod config_model_functions;
mod config_model_writes;
mod config_schema;
mod draft_functions;
mod draft_rules;
mod effective_judged_rules;
mod save_judged_rule;
mod saved_before_power_cut;
// Real shells, links and bytes that are not text. What a list shows is the same on every platform.
#[cfg(unix)]
mod secrets;
mod templates;
mod workflow_drafts;
mod workflow_inputs;
mod workflow_model;
mod workspace;
