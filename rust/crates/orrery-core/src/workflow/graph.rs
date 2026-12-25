//! Graph helpers shared by validation, the engine and the CLI.

use std::collections::HashSet;

use orrery_model::workflow::Graph;
use orrery_model::{Edge, NodeDef};

use crate::util::mermaid_text::{mermaid_ids, mermaid_string, mermaid_title};

pub fn outgoing<'a>(graph: impl Into<Graph<'a>>, node_id: &str) -> impl Iterator<Item = &'a Edge> {
    graph.into().edges.iter().filter(move |edge| edge.from == node_id)
}

/// Nodes reachable from `start` following edges regardless of conditions.
pub fn reachable<'a>(graph: impl Into<Graph<'a>>) -> HashSet<&'a str> {
    let graph = graph.into();
    let mut seen = HashSet::new();
    let mut stack = vec![graph.start];
    while let Some(id) = stack.pop() {
        if seen.insert(id) {
            stack.extend(outgoing(graph, id).map(|edge| edge.to.as_str()));
        }
    }
    seen
}

/// A node's shape around its name, which is user-authored text (#1315).
fn shape(node: &NodeDef, id: &str, node_id: &str) -> String {
    let name = node.name().unwrap_or(id);
    let named = |kind: &str| mermaid_string(&format!("{kind}: {name}"));
    match node {
        NodeDef::Start(_) => format!("{node_id}(({}))", mermaid_string("start")),
        NodeDef::End(_) => format!("{node_id}((({})))", mermaid_string(name)),
        NodeDef::Decision(_) | NodeDef::Gate(_) => format!("{node_id}{{{}}}", mermaid_string(name)),
        NodeDef::Loop(_) => format!("{node_id}[[{}]]", named("loop")),
        NodeDef::Parallel(_) => format!("{node_id}[[{}]]", named("parallel")),
        NodeDef::Subworkflow(_) => format!("{node_id}[[{}]]", named("sub")),
        NodeDef::Agent(_) | NodeDef::Set(_) | NodeDef::Custom(_) => format!("{node_id}[{}]", mermaid_string(name)),
    }
}

/// Render a graph as Mermaid (flowchart TD) for docs, PR descriptions and UIs. Node names, edge labels
/// and conditions are text: each is written as a quoted Mermaid string (`util::mermaid_text`), so
/// punctuation, quotes and line breaks in them show as typed and never change the diagram's nodes or
/// edges.
pub fn to_mermaid<'a>(graph: impl Into<Graph<'a>>, title: Option<&str>) -> String {
    let graph = graph.into();
    let mut lines = Vec::new();
    if let Some(title) = title.filter(|title| !title.is_empty()) {
        lines.extend([
            "---".to_owned(),
            format!("title: {}", mermaid_title(title)),
            "---".to_owned(),
        ]);
    }
    lines.push("flowchart TD".to_owned());
    let mut ids = mermaid_ids(graph.nodes.keys().map(String::as_str));
    for (id, node) in graph.nodes {
        lines.push(format!("  {}", shape(node, id, &ids.id(id, id))));
    }
    for edge in graph.edges {
        let from = ids.id(&edge.from, &edge.from);
        let to = ids.id(&edge.to, &edge.to);
        let text = edge.label.as_ref().or(edge.when.as_ref());
        lines.push(match text.filter(|text| !text.is_empty()) {
            Some(text) => format!("  {from} -->|{}| {to}", mermaid_string(text)),
            None => format!("  {from} --> {to}"),
        });
    }
    lines.join("\n")
}
