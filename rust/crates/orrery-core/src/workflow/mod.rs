//! Workflow definitions: reading them, checking them, and what a graph's edges say.

pub mod graph;
pub mod load;
pub mod one_off;
pub mod phone_gate;
pub mod revision;
mod shown_files;
pub mod unlisted;
pub mod validate;
pub mod vars;
pub mod work_item;

pub use graph::{outgoing, reachable, to_mermaid};
pub use load::{
    WorkflowRegistry, load_workflow_file, load_workflows, parse_workflow, parse_workflow_document, read_workflow,
};
pub use one_off::{
    CheckedOneOff, OneOffAutomatic, OneOffCheck, OneOffCheckContext, OneOffExtra, OneOffGraph, OneOffPart,
    OneOffPrompt, OneOffReach, OneOffReached, check_one_off_workflow, one_off_definition, one_off_parts, one_off_reach,
    one_off_revision,
};
pub use orrery_model::workflow::{Graph, ValidationIssue, ValidationResult, is_container_node, retry_budget};
pub use orrery_model::workflow_inputs::{
    WorkflowInputsResult, redact_workflow_input_schema, sensitive_input_names, validate_workflow_inputs,
};
pub use phone_gate::{PHONE_GATE_SHAPE, PHONE_GATE_STEP_NAME_MAX, PhoneGate, phone_gate_of};
pub use revision::{INLINE_SEP, inline_definition, inline_workflow_definition, workflow_revision};
pub use unlisted::{UnlistedWorkflowKind, one_off_workflow_id, unlisted_workflow_id, unlisted_workflow_kind};
pub use validate::{
    CapabilityCheck, CollaborationCheck, Issues, NodeIssue, NodeValidation, ValidationContext, validate_workflow,
};
pub use vars::{evaluate_vars, var_expression};
pub use work_item::launch_work_item_problem;
