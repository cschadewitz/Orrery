//! Shared schema parsing for builtin nodes at load time and before execution side effects.

use orrery_base::ErrorCode;
use orrery_js::json::{Value, json, to_value};
use orrery_model::NodeDef;
use orrery_run::model::{NodeIssue, NodeValidation};
use orrery_run::step::{StepContext, StepOutcome};
use orrery_schema::Parse;

/// The node's own fields, read by the schema of its type.
pub(crate) fn parse_node<T: Parse>(node: &NodeDef) -> Result<T, Vec<NodeIssue>> {
    T::parse(&to_value(node)).map_err(|error| {
        let issues = error.issues.iter().map(|issue| NodeIssue {
            path: Some(issue.dotted()),
            message: issue.message.clone(),
        });
        issues.collect()
    })
}

pub(crate) fn validate_node<T: Parse>(node: &NodeDef) -> NodeValidation {
    NodeValidation {
        errors: parse_node::<T>(node).err().unwrap_or_default(),
        ..NodeValidation::default()
    }
}

pub(crate) fn invalid_node(ctx: &dyn StepContext, issues: &[NodeIssue]) -> StepOutcome {
    let path = |issue: &NodeIssue| issue.path.clone().filter(|path| !path.is_empty());
    let lines: Vec<String> = issues
        .iter()
        .map(|issue| format!("{}: {}", path(issue).as_deref().unwrap_or("node"), issue.message))
        .collect();
    let message = format!("{} '{}': {}", ctx.node().r#type(), ctx.node_id(), lines.join("; "));
    let issues: Vec<Value> = issues
        .iter()
        .map(|issue| json!({ "path": issue.path, "message": issue.message }))
        .collect();
    StepOutcome::failed(ErrorCode::WorkflowInvalid, message).with_details(json!({ "issues": issues }))
}
