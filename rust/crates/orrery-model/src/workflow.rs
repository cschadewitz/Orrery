//! The hand-written half of packages/core/src/model/workflow.ts, and the words every check of a
//! definition reports in. The types are generated; the checks across a graph are in
//! `orrery_core::workflow`.
//!
//! Piece: CORE.

use indexmap::IndexMap;
use orrery_js::json::{Exotic, Value};
use orrery_js::number;
use orrery_schema::RefineCtx;
use serde::Serialize;

use crate::hooks::{hooks_enabled, workflow_hook_issues};
use crate::{CapabilityScope, Edge, NodeDef, WorkflowCapabilityScope, WorkflowDefinition, WorkflowGraph};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct ValidationIssue {
    pub path: String,
    pub message: String,
}

impl ValidationIssue {
    pub fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ValidationResult {
    pub ok: bool,
    pub errors: Vec<ValidationIssue>,
    pub warnings: Vec<ValidationIssue>,
}

impl ValidationResult {
    /// Ok when there are no errors.
    pub fn new(errors: Vec<ValidationIssue>, warnings: Vec<ValidationIssue>) -> Self {
        Self {
            ok: errors.is_empty(),
            errors,
            warnings,
        }
    }
}

/// The graph of a definition, or one nested in it. TypeScript passes either as a `WorkflowGraph`.
#[derive(Clone, Copy, Debug)]
pub struct Graph<'a> {
    pub start: &'a str,
    pub nodes: &'a IndexMap<String, NodeDef>,
    pub edges: &'a [Edge],
}

impl<'a> From<&'a WorkflowGraph> for Graph<'a> {
    fn from(graph: &'a WorkflowGraph) -> Self {
        Self {
            start: &graph.start,
            nodes: &graph.nodes,
            edges: &graph.edges,
        }
    }
}

impl<'a> From<&'a WorkflowDefinition> for Graph<'a> {
    fn from(definition: &'a WorkflowDefinition) -> Self {
        Self {
            start: &definition.start,
            nodes: &definition.nodes,
            edges: &definition.edges,
        }
    }
}

/// The scope without the hooks marker, which capability resolution never reads.
impl From<&WorkflowCapabilityScope> for CapabilityScope {
    fn from(scope: &WorkflowCapabilityScope) -> Self {
        Self {
            mcp_servers: scope.mcp_servers.clone(),
            skills: scope.skills.clone(),
        }
    }
}

/// The refinement of `WorkflowDefinitionSchema`.
pub fn check_workflow(value: &Value, ctx: &mut RefineCtx) {
    for issue in workflow_hook_issues(value, hooks_enabled(None)) {
        ctx.add_issue(issue.path, issue.message);
    }
}

/// Attempts the interpreter gives a node before a retryable failure fails the run. Node-level
/// `maxAttempts` wins; agent nodes fall back to their completion policy; everything else runs once.
pub fn retry_budget(node: &NodeDef) -> i64 {
    node.max_attempts().unwrap_or_else(|| match node {
        NodeDef::Agent(agent) => agent.completion.max_attempts,
        // A custom node's fields are its own, and its executor may read a completion policy there.
        NodeDef::Custom(custom) => custom
            .extra
            .get("completion")
            .and_then(|completion| completion.get("maxAttempts"))
            .map_or(1, unchecked_attempts),
        _ => 1,
    })
}

/// The attempts that `attempt < limit` allows for a `limit` that no schema has checked.
fn unchecked_attempts(limit: &Value) -> i64 {
    let limit = match limit {
        Value::Number(limit) => limit.as_f64().unwrap_or(1.0),
        Value::String(limit) => number::from_string(limit),
        limit if Exotic::of(limit) == Some(Exotic::Infinity) => f64::INFINITY,
        _ => 1.0,
    };
    // `NaN` becomes 0, and nothing is below either.
    limit.ceil() as i64
}

/// Whether a node runs other nodes: a loop, a parallel or a subworkflow.
pub fn is_container_node(node: &NodeDef) -> bool {
    matches!(node, NodeDef::Loop(_) | NodeDef::Parallel(_) | NodeDef::Subworkflow(_))
}
