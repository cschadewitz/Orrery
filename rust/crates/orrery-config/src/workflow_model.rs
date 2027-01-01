//! The workflow projection: a `WorkflowDefinition` from the registry in, the display shapes
//! of orrery-protocol out. Pure functions over the definition - no store, no clock - so the
//! fold from ten node types to one display record is testable on its own and is the same fold
//! for a top-level workflow and for a graph written inline inside one.
//!
//! Two things happen here that no client should have to do for itself:
//!
//! - **The per-type field fold.** A `NodeDef` is a union whose bodies carry artifact specs,
//!   completion policies and whole nested graphs. `WorkflowNodeView.fields` is the flat record
//!   of what the viewer actually shows per type (the protocol's workflows.ts has the table), so drawing
//!   an `agent` node does not mean re-implementing `AgentSelector` in the renderer.
//! - **Inline graphs become addressable workflows.** A loop body, a `forEach` body and each
//!   named `parallel` branch is a graph of its own with no id in the file. The engine gives it
//!   one when it runs it - `parent::node`, `parent::node::branch` - and this gives it the same
//!   one, so a nested graph on the wire and a nested graph fetched by id are one thing. The
//!   spelling is the orchestrator's `resolve_definition`'s and it is published as
//!   `INLINE_WORKFLOW_SEPARATOR`.

use indexmap::IndexMap;
use orrery_base::{Json, JsonObject, json};
use orrery_core::workflow::{redact_workflow_input_schema, sensitive_input_names};
use orrery_js::json as js;
use orrery_model::{Edge, NodeDef, SubworkflowRef, WorkflowDefinition, WorkflowGraph};
use orrery_protocol::{
    INLINE_WORKFLOW_SEPARATOR, WorkflowEdgeView, WorkflowInputSchemaView, WorkflowNodeView, WorkflowSummaryView,
    WorkflowView,
};

/// The base fields every node has; they are lifted onto the view or never sent, so they are not
/// `fields`. `hooks` (#1933) is never sent: a hook definition stays on its daemon, so neither the
/// app nor a daemon that delegates here and reads the workflow (#1947) is ever given one.
const BASE_NODE_KEYS: [&str; 6] = ["type", "name", "description", "meta", "maxAttempts", "hooks"];

type Fields = IndexMap<String, Json>;

fn edge_view(edge: &Edge) -> WorkflowEdgeView {
    let given = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
    WorkflowEdgeView {
        from: edge.from.clone(),
        to: edge.to.clone(),
        when: given(&edge.when),
        label: given(&edge.label),
    }
}

/// `{ role }`, `{ id }` or the bare string an `agent` node's selector may be, flattened.
fn agent_fields(selector: &Json, fields: &mut Fields) {
    if selector.is_string() {
        fields.insert("agentId".to_owned(), selector.clone());
    } else if let Some(role) = selector.get("role").filter(|role| role.is_string()) {
        fields.insert("role".to_owned(), role.clone());
    } else if let Some(id) = selector.get("id").filter(|id| id.is_string()) {
        fields.insert("agentId".to_owned(), id.clone());
    }
}

/// A container's body when it names a registered workflow rather than writing one inline.
fn referenced_workflow(body: &SubworkflowRef) -> Option<&str> {
    match body {
        SubworkflowRef::Workflow(body) => Some(&*body.workflow).filter(|name| !name.is_empty()),
        SubworkflowRef::Graph(_) => None,
    }
}

/// What the inspector shows for this node, by type. A `custom:<name>` node is a plugin's and
/// the protocol has nothing true to say about its shape, so everything but the base fields
/// goes through.
pub fn node_fields(node: &NodeDef) -> IndexMap<String, Json> {
    let mut fields = Fields::new();
    let Json::Object(written) = js::to_value(node) else {
        return fields;
    };
    // An absent field has no key in `written`, so it gets none here either.
    let pick = |fields: &mut Fields, names: &[&str]| {
        for name in names {
            if let Some(value) = written.get(*name) {
                fields.insert((*name).to_owned(), value.clone());
            }
        }
    };
    match node {
        NodeDef::Start(_) => {}
        NodeDef::End(_) => pick(&mut fields, &["outcome", "message"]),
        NodeDef::Agent(node) => {
            agent_fields(&written["agent"], &mut fields);
            pick(&mut fields, &["template", "prompt", "inputs", "produces", "completion"]);
            if !node.vars.is_empty() {
                pick(&mut fields, &["vars"]);
            }
        }
        NodeDef::Decision(_) => pick(&mut fields, &["source", "options", "defaultOption"]),
        NodeDef::Gate(_) => pick(&mut fields, &["question", "options", "autoApproveWhen", "autoOption"]),
        NodeDef::Set(_) => pick(&mut fields, &["vars"]),
        NodeDef::Loop(node) => {
            pick(
                &mut fields,
                &[
                    "mode",
                    "condition",
                    "items",
                    "itemVar",
                    "indexVar",
                    "maxIterations",
                    "breakOnFailure",
                ],
            );
            // The body is either a registered workflow (named here) or an inline graph (which
            // arrives as `nested` instead) - never the graph itself, inside `fields`.
            if let Some(workflow) = referenced_workflow(&node.body) {
                fields.insert("workflow".to_owned(), json!(workflow));
            }
        }
        NodeDef::Parallel(node) => {
            pick(&mut fields, &["concurrency", "join", "failFast"]);
            if let Some(branches) = &node.branches {
                let names: Vec<&String> = branches.keys().collect();
                fields.insert("branches".to_owned(), json!(names));
            }
            if let Some(each) = &node.for_each {
                let mut shown = JsonObject::new();
                for name in [
                    "items",
                    "itemVar",
                    "indexVar",
                    "key",
                    "dependsOn",
                    "workflow",
                    "workItemId",
                ] {
                    if let Some(value) = written["forEach"].get(name) {
                        shown.insert(name.to_owned(), value.clone());
                    }
                }
                if let Some(workflow) = each.body.as_ref().and_then(referenced_workflow) {
                    shown.insert("body".to_owned(), json!(workflow));
                }
                fields.insert("forEach".to_owned(), Json::Object(shown));
            }
        }
        NodeDef::Subworkflow(_) => pick(&mut fields, &["workflow", "vars"]),
        NodeDef::Custom(_) => {
            for (key, value) in &written {
                if !BASE_NODE_KEYS.contains(&&**key) {
                    fields.insert(key.clone(), value.clone());
                }
            }
        }
    }
    fields
}

fn inline_graph(body: &SubworkflowRef) -> Option<&WorkflowGraph> {
    match body {
        SubworkflowRef::Graph(body) => Some(&body.graph),
        SubworkflowRef::Workflow(_) => None,
    }
}

/// The graphs written inline inside one node, with the ids the engine addresses them by.
fn nested_graphs<'a>(node_id: &str, node: &'a NodeDef) -> Vec<(String, &'a WorkflowGraph)> {
    let mut out = Vec::new();
    match node {
        NodeDef::Loop(node) => {
            out.extend(inline_graph(&node.body).map(|graph| (node_id.to_owned(), graph)));
        }
        NodeDef::Parallel(node) => {
            let each = node.for_each.as_ref().and_then(|each| each.body.as_ref());
            out.extend(each.and_then(inline_graph).map(|graph| (node_id.to_owned(), graph)));
            for (branch, body) in node.branches.iter().flatten() {
                let id = || format!("{node_id}{INLINE_WORKFLOW_SEPARATOR}{branch}");
                out.extend(inline_graph(body).map(|graph| (id(), graph)));
            }
        }
        _ => {}
    }
    out
}

fn node_view(parent_id: &str, id: &str, node: &NodeDef, version: &str) -> WorkflowNodeView {
    let nested: Vec<WorkflowView> = nested_graphs(id, node)
        .into_iter()
        .map(|(suffix, graph)| {
            graph_view(
                &format!("{parent_id}{INLINE_WORKFLOW_SEPARATOR}{suffix}"),
                (&graph.start, &graph.nodes, &graph.edges),
                version,
            )
        })
        .collect();
    WorkflowNodeView {
        id: id.to_owned(),
        r#type: node.r#type().to_owned(),
        fields: node_fields(node),
        name: node.name().map(str::to_owned),
        description: node.description().map(str::to_owned),
        max_attempts: node.max_attempts(),
        nested: (!nested.is_empty()).then_some(nested),
    }
}

/// A nested graph as a `WorkflowView` of its own. It is named after its id and stamped with
/// its parent's version, because that is what it has: an inline graph is part of its parent's
/// file and has no version, no description and no declared inputs of its own. It carries no
/// `versions` either - the version list is the top-level workflow's.
fn graph_view(
    id: &str,
    (start, nodes, edges): (&str, &IndexMap<String, NodeDef>, &[Edge]),
    version: &str,
) -> WorkflowView {
    WorkflowView {
        id: id.to_owned(),
        name: id.to_owned(),
        version: version.to_owned(),
        description: None,
        start: start.to_owned(),
        inputs: None,
        input_schema: None,
        vars: None,
        nodes: nodes
            .iter()
            .map(|(node_id, node)| node_view(id, node_id, node, version))
            .collect(),
        edges: edges.iter().map(edge_view).collect(),
        versions: None,
        pinned: None,
    }
}

/// One workflow, whole, with the versions the daemon can see for it (`WorkflowView.versions`).
pub fn workflow_view(def: &WorkflowDefinition, versions: &[String], pinned: bool) -> WorkflowView {
    let hidden = sensitive_input_names(def.input_schema.as_ref());
    // The workflow's default `vars`, less any whose input is declared sensitive (#330).
    let vars: IndexMap<String, Json> = def
        .vars
        .iter()
        .filter(|(name, _)| !hidden.contains(&name.as_str()))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    WorkflowView {
        name: def.name.clone(),
        description: def.description.clone(),
        inputs: (!def.inputs.is_empty()).then(|| def.inputs.clone()),
        input_schema: def
            .input_schema
            .as_ref()
            .map(|schema| schema_view(&redact_workflow_input_schema(schema))),
        vars: (!vars.is_empty()).then_some(vars),
        versions: Some(versions.to_vec()),
        pinned: Some(pinned),
        ..graph_view(&def.id, (&def.start, &def.nodes, &def.edges), &def.version)
    }
}

/// The wire's type for a schema leaves room for what a newer daemon adds; ours always fits it.
fn schema_view(schema: &orrery_model::WorkflowInputSchema) -> WorkflowInputSchemaView {
    match js::from_value(js::to_value(schema)) {
        Ok(view) => view,
        Err(error) => unreachable!("the wire has no form for an input schema: {error}"),
    }
}

/// One workflow as a row. Counts the top-level graph only; nested graphs are their own.
pub fn workflow_summary_view(def: &WorkflowDefinition) -> WorkflowSummaryView {
    WorkflowSummaryView {
        id: def.id.clone(),
        name: def.name.clone(),
        version: def.version.clone(),
        node_count: def.nodes.len() as i64,
        edge_count: def.edges.len() as i64,
        start: def.start.clone(),
        description: def.description.clone(),
    }
}
