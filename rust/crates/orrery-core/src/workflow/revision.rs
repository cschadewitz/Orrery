//! A definition's identity and the definitions inside it, from packages/engine/src/orchestrator.ts: the
//! daemon's reads need them as well as the interpreter.

use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_js::json::{self, Exotic, Value};
use orrery_model::workflow::Graph;
use orrery_model::{NodeDef, SubworkflowRef, WorkflowCapabilityScope, WorkflowDefinition};

use crate::canonical_json_unbounded;
use crate::util::hash::sha256;

/// Between the ids of a definition and of the nodes that hold a nested graph.
pub const INLINE_SEP: &str = "::";

/// The deterministic content digest of a definition (#330): SHA-256 over its JSON with object keys
/// sorted and `undefined` members dropped, so the copy on disk and the copy the workflow-version store
/// round-trips hash alike. Version text alone is not identity: a file can change without its `version`
/// changing, so this is what a preflight hands a client and what admission and the same-version
/// collision check compare.
pub fn workflow_revision(definition: &WorkflowDefinition) -> String {
    let mut value = json::to_value(definition);
    only_json(&mut value);
    format!("sha256:{}", sha256(&canonical_json_unbounded(&value)))
}

/// What a YAML file can hold and JSON cannot: `.nan` is `null`, and a date, a set or a map is an object
/// without fields. The TypeScript digests a buffer's bytes as fields, but they are not known here.
fn only_json(value: &mut Value) {
    match Exotic::of(value) {
        None => {}
        Some(Exotic::Instance(_)) => *value = Value::Object(json::Map::new()),
        Some(_) => *value = Value::Null,
    }
    match value {
        Value::Array(items) => items.iter_mut().for_each(only_json),
        Value::Object(fields) => fields.values_mut().for_each(only_json),
        _ => {}
    }
}

/// The definition an inline id (`root::loopNode`, `root::parallelNode::branch`) names inside its root
/// definition, built the way the interpreter builds it, so its [`workflow_revision`] is the one an inline
/// run recorded. Pure: it reads nothing, so a read-only recovery preview can use it.
pub fn inline_workflow_definition(root: &WorkflowDefinition, workflow_id: &str) -> Result<WorkflowDefinition> {
    let missing = |what: String| {
        let message = format!("inline workflow {workflow_id}: {what}");
        OrreryError::new(ErrorCode::WorkflowNotFound, message)
    };
    let mut graph = Graph::from(root);
    let mut path = workflow_id.split(INLINE_SEP).skip(1);
    while let Some(id) = path.next() {
        graph = match graph.nodes.get(id) {
            None => return Err(missing(format!("node '{id}' not found"))),
            Some(NodeDef::Loop(node)) => match &node.body {
                SubworkflowRef::Graph(body) => &body.graph,
                SubworkflowRef::Workflow(_) => return Err(missing("loop body is a reference".to_owned())),
            },
            Some(NodeDef::Parallel(node)) => match &node.for_each {
                Some(each) => match &each.body {
                    Some(SubworkflowRef::Graph(body)) => &body.graph,
                    _ => return Err(missing("forEach body is a reference".to_owned())),
                },
                None => {
                    let branch = path.next();
                    let found = node.branches.as_ref().and_then(|branches| branches.get(branch?));
                    match found {
                        Some(SubworkflowRef::Graph(body)) => &body.graph,
                        _ => {
                            let branch = branch.unwrap_or("undefined");
                            return Err(missing(format!("branch '{branch}' not found")));
                        }
                    }
                }
            },
            Some(_) => return Err(missing(format!("node '{id}' has no nested graph"))),
        }
        .into();
    }
    // A nested graph is part of its root's file, so it runs under the root's workflow scope (#335).
    Ok(inline_definition(
        workflow_id,
        graph,
        &root.version,
        root.capabilities.as_ref(),
    ))
}

/// A nested graph as a definition of its own.
pub fn inline_definition<'a>(
    id: &str,
    graph: impl Into<Graph<'a>>,
    version: &str,
    capabilities: Option<&WorkflowCapabilityScope>,
) -> WorkflowDefinition {
    let graph = graph.into();
    WorkflowDefinition {
        version: version.to_owned(),
        capabilities: capabilities.cloned(),
        edges: graph.edges.to_vec(),
        ..WorkflowDefinition::new(
            id.to_owned(),
            id.to_owned(),
            graph.start.to_owned(),
            graph.nodes.clone(),
        )
    }
}
