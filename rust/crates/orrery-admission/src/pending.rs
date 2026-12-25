//! What this crate takes from crates that have not landed it yet. Each goes when the real one does.

use orrery_base::JsonObject;
use orrery_model::pending::WorkflowInputSchema;

/// CORE: `validateWorkflowInputs({ vars: {}, inputSchema }, values)`, `None` when it is not valid.
pub fn validate_workflow_inputs(_: &WorkflowInputSchema, _: &JsonObject) -> Option<JsonObject> {
    todo!("CORE: validateWorkflowInputs")
}

/// SCHEMA: `redactWorkflowInputSchema`.
pub fn redact_workflow_input_schema(_: &WorkflowInputSchema) -> WorkflowInputSchema {
    todo!("SCHEMA: redactWorkflowInputSchema")
}
