//! The functions of packages/protocol/src/workflow-drafts.ts.

use orrery_js::json::Value;

use crate::generated::workflow_drafts::DraftGraphStep;

/// The stable key a graph's layout is filed under: `""` for the root, `loop` / `fan[a]` / `fan[*]` below it.
pub fn draft_graph_key(path: &[DraftGraphStep]) -> String {
    let steps: Vec<String> = path
        .iter()
        .map(|step| match &step.branch {
            Some(branch) => format!("{}[{branch}]", step.node),
            None if step.for_each => format!("{}[*]", step.node),
            None => step.node.clone(),
        })
        .collect();
    steps.join("/")
}

/// `NodeBodySchema`: "a node needs a type".
pub fn refine_node_body(node: &Value) -> bool {
    node.get("type").is_some_and(Value::is_string)
}

/// `WorkflowDeleteParamsSchema`: a delete that is not a preview names what it deletes.
pub fn refine_workflow_delete_params(params: &Value) -> bool {
    params.get("validateOnly") == Some(&Value::Bool(true)) || params.get("expectedSourceRevision").is_some()
}

/// `WorkflowRenameParamsSchema`: a rename that is not a preview names the review it applies.
pub fn refine_workflow_rename_params(params: &Value) -> bool {
    params.get("validateOnly") == Some(&Value::Bool(true)) || params.get("reviewToken").is_some()
}
