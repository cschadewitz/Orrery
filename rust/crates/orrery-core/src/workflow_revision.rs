//! A definition's content digest and the definitions nested in it, from
//! packages/engine/src/orchestrator.ts. Here because the control model, the config generations and
//! the operator views need them too.

use indexmap::IndexMap;
use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_js::json;
use orrery_model::generated::model_workflow::WorkflowCapabilityScope;
use orrery_model::{NodeDef, RunState, RunStatus, SubworkflowRef, WorkflowDefinition, WorkflowGraph};

use crate::canonical_json_unbounded;
use crate::util::hash::sha256;

/// Between the parts of an inline workflow's id: `root::loopNode`, `root::parallelNode::branch`.
pub const INLINE_SEP: &str = "::";

/// `workflowRevision`: the deterministic content digest of a definition (#330), SHA-256 over its
/// JSON with object keys sorted, so the copy on disk and the copy the workflow-version store
/// round-trips hash alike. Version text alone is not identity (a file can change without its
/// `version` changing), so this is what a preflight hands a client and what admission and the
/// same-version collision check compare.
pub fn workflow_revision(definition: &WorkflowDefinition) -> String {
    let text = canonical_json_unbounded(&json::to_value(definition));
    format!("sha256:{}", sha256(&text))
}

/// `inlineWorkflowDefinition`: the definition an inline id names inside its root definition, built
/// the way the interpreter builds it, so its [`workflow_revision`] is the one an inline run
/// recorded. Pure: it reads nothing, so a read-only recovery preview can use it.
pub fn inline_workflow_definition(root: &WorkflowDefinition, workflow_id: &str) -> Result<WorkflowDefinition> {
    let not_found = |what: String| {
        OrreryError::new(
            ErrorCode::WorkflowNotFound,
            format!("inline workflow {workflow_id}: {what}"),
        )
    };
    let mut graph: Option<&WorkflowGraph> = None;
    let mut path = workflow_id.split(INLINE_SEP).skip(1);
    while let Some(part) = path.next() {
        let nodes = graph.map_or(&root.nodes, |graph| &graph.nodes);
        let node = nodes
            .get(part)
            .ok_or_else(|| not_found(format!("node '{part}' not found")))?;
        graph = Some(match node {
            NodeDef::Loop(node) => {
                nested(Some(&node.body)).ok_or_else(|| not_found("loop body is a reference".into()))?
            }
            NodeDef::Parallel(node) => match &node.for_each {
                Some(for_each) => {
                    nested(for_each.body.as_ref()).ok_or_else(|| not_found("forEach body is a reference".into()))?
                }
                None => {
                    let branch = path.next();
                    let reference = branch.and_then(|branch| node.branches.as_ref()?.get(branch));
                    nested(reference)
                        .ok_or_else(|| not_found(format!("branch '{}' not found", branch.unwrap_or("undefined"))))?
                }
            },
            NodeDef::Start(_)
            | NodeDef::End(_)
            | NodeDef::Agent(_)
            | NodeDef::Decision(_)
            | NodeDef::Gate(_)
            | NodeDef::Set(_)
            | NodeDef::Subworkflow(_)
            | NodeDef::Custom(_) => return Err(not_found(format!("node '{part}' has no nested graph"))),
        });
    }
    let own_graph;
    let graph = match graph {
        Some(graph) => graph,
        None => {
            own_graph = WorkflowGraph {
                start: root.start.clone(),
                nodes: root.nodes.clone(),
                edges: root.edges.clone(),
            };
            &own_graph
        }
    };
    // A nested graph is part of its root's file, so it runs under the root's workflow scope (#335).
    Ok(inline_definition(
        workflow_id,
        graph,
        &root.version,
        root.capabilities.clone(),
    ))
}

fn nested(reference: Option<&SubworkflowRef>) -> Option<&WorkflowGraph> {
    match reference? {
        SubworkflowRef::Graph(nested) => Some(&nested.graph),
        SubworkflowRef::Workflow(_) => None,
    }
}

/// `inlineDefinition`: a graph as a definition of its own.
pub fn inline_definition(
    id: &str,
    graph: &WorkflowGraph,
    version: &str,
    capabilities: Option<WorkflowCapabilityScope>,
) -> WorkflowDefinition {
    WorkflowDefinition {
        version: version.to_owned(),
        vars: IndexMap::new(),
        inputs: IndexMap::new(),
        edges: graph.edges.clone(),
        capabilities,
        ..WorkflowDefinition::new(id.to_owned(), id.to_owned(), graph.start.clone(), graph.nodes.clone())
    }
}

/// `isTerminalStatus`: the run can no longer change.
pub fn is_terminal_status(status: RunStatus) -> bool {
    matches!(status, RunStatus::Completed | RunStatus::Failed | RunStatus::Cancelled)
}

/// `isTerminal`.
pub fn is_terminal(state: &RunState) -> bool {
    is_terminal_status(state.run.status)
}

#[cfg(test)]
mod tests {
    use orrery_base::{Json, json};
    use pretty_assertions::assert_eq;

    use super::*;

    fn once(body: Json) -> Json {
        json!({
            "type": "loop", "mode": "until", "condition": "true", "itemVar": "item", "indexVar": "index",
            "maxIterations": 1, "breakOnFailure": true, "body": body,
        })
    }

    fn fan_out(mut over: Json) -> Json {
        let more = json!({ "type": "parallel", "concurrency": 2, "join": "all", "failFast": true });
        over.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        over
    }

    fn root() -> WorkflowDefinition {
        let end = json!({ "start": "e", "nodes": { "e": { "type": "end", "outcome": "success" } }, "edges": [] });
        let root = json!({
            "id": "root", "name": "Root", "version": "7", "vars": {}, "inputs": {}, "start": "s",
            "capabilities": { "hooks": true },
            "nodes": {
                "s": { "type": "start" },
                "again": once(json!({ "graph": {
                    "start": "both", "edges": [],
                    "nodes": { "both": fan_out(json!({ "branches": { "a": { "graph": end }, "b": { "workflow": "x" } } })) },
                } })),
                "each": fan_out(json!({ "forEach": {
                    "items": "vars.list", "itemVar": "item", "indexVar": "index", "body": { "graph": end },
                } })),
                "far": once(json!({ "workflow": "x" })),
            },
            "edges": [],
        });
        orrery_js::json::from_value(root).unwrap()
    }

    #[test]
    fn builds_nested_definitions_as_the_interpreter_does() {
        let root = root();
        let inner = inline_workflow_definition(&root, "root::again::both::a").unwrap();
        assert_eq!(
            (inner.id.as_str(), inner.name.as_str()),
            ("root::again::both::a", "root::again::both::a")
        );
        assert_eq!((inner.version.as_str(), inner.start.as_str()), ("7", "e"));
        assert_eq!(inner.capabilities, root.capabilities);
        assert_eq!(inline_workflow_definition(&root, "root::each").unwrap().start, "e");
        let whole = inline_workflow_definition(&root, "root").unwrap();
        assert_eq!((whole.nodes.len(), whole.name.as_str()), (4, "root"));
    }

    #[test]
    fn says_which_part_of_an_inline_id_has_no_graph() {
        let refused = |id: &str| inline_workflow_definition(&root(), id).unwrap_err();
        let because = |id: &str, why: &str| {
            assert!(refused(id).is(ErrorCode::WorkflowNotFound));
            assert_eq!(refused(id).message(), format!("inline workflow {id}: {why}"));
        };
        because("root::nope", "node 'nope' not found");
        because("root::s", "node 's' has no nested graph");
        because("root::far", "loop body is a reference");
        because("root::again::both", "branch 'undefined' not found");
        because("root::again::both::b", "branch 'b' not found");
    }

    #[test]
    fn a_revision_is_of_the_content_and_not_of_its_order() {
        let mut other = root();
        assert_eq!(workflow_revision(&other), workflow_revision(&root()));
        other.nodes.reverse();
        assert_eq!(workflow_revision(&other), workflow_revision(&root()));
        other.name = "Other".into();
        assert_ne!(workflow_revision(&other), workflow_revision(&root()));
    }
}
