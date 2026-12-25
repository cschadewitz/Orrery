//! Generated from packages/protocol/src/server-workflows.ts by rust/schema-export. Do not edit.

/// The fixed code a workflow is refused with when its bytes are not shown to be a valid, hook-free
/// workflow (#1947): it declares hooks, or it could not be classified at all.
pub const WORKFLOW_NOT_HOOK_FREE: &str = "WORKFLOW_NOT_HOOK_FREE";

/// Where copies go under the server root.
pub const COPIED_WORKFLOWS: &str = "copied/workflows";

pub const COPIED_TEMPLATES: &str = "copied/templates";
