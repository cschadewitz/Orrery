//! The rules of a permission policy, one module for each of the TypeScript's test files.

#[path = "../common/mod.rs"]
mod common;

mod command_rules;
mod judge_kinds;
mod judged_advice;
mod judged_lane;
mod judged_network;
mod judges;
mod mcp_title;
mod memory_tools;
mod permission_lifetime_rollback;
mod permission_rule_record;
mod permission_writer_compatibility;
mod policy_call;
mod recorded;
mod saved_judged_rules;
mod standing_preview;
mod tool_hooks;
mod verified_targets;
