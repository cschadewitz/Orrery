//! Applying a batch of edits to a draft's YAML and its layout.

use indexmap::IndexMap;
use orrery_base::{ErrorCode, Json, OrreryError, Result};
use orrery_js::{json as js, number, string};
use orrery_protocol::generated::workflow_drafts::{
    DraftLayoutGraphs, DraftOperationSetWorkflow, DraftOperationUpdateEdge, DraftOperationUpdateNode,
};
use orrery_protocol::workflow_drafts::draft_graph_key;
use orrery_protocol::{DraftGraphStep, DraftLayout, DraftOperation, ProtocolFault};
use orrery_yaml::{Document, Key, Node, Object, Pair, ParseOptions, Value, YamlMap, YamlSeq, path};
use serde::Serialize;

use super::MAX_TEXT;
use super::preserving::{delete_preserving, map_at, set_preserving};
use crate::generated::workflow_drafts::Snapshot;
use crate::refusals::invalid;

type Graphs = IndexMap<String, IndexMap<String, DraftLayoutGraphs>>;

/// Apply a batch to the draft's text and layout; all of it, or a refusal naming the step.
pub fn apply_operations(
    text: &str,
    layout: &DraftLayout,
    ops: &[DraftOperation],
    workflow_id: &str,
) -> Result<Snapshot> {
    let mut document = Document::parse(text, ParseOptions::default());
    if !document.errors.is_empty() {
        return Err(invalid("The draft's YAML does not parse."));
    }
    let mut graphs = layout.graphs.clone();
    for (index, op) in ops.iter().enumerate() {
        apply_one(&mut document, &mut graphs, op).map_err(|error| {
            if !error.is_orrery() && ProtocolFault::of(&error).is_none() {
                return error;
            }
            let message = if ops.len() > 1 {
                format!("Step {}: {}", index + 1, error.message())
            } else {
                error.message().to_owned()
            };
            OrreryError::new(ErrorCode::ConfigInvalid, message)
        })?;
    }
    let next = document.write()?;
    if string::len(&next) > MAX_TEXT {
        return Err(invalid("The workflow would exceed the editing bound."));
    }
    let reparsed = Document::parse(&next, ParseOptions::default());
    if !reparsed.errors.is_empty() {
        return Err(invalid("That change would leave the YAML unreadable."));
    }
    if text_at(reparsed.get("id")).as_deref() != Some(workflow_id) {
        return Err(invalid("A draft cannot change the workflow's id."));
    }
    graphs.retain(|_, pins| !pins.is_empty());
    Ok(Snapshot {
        text: next,
        layout: DraftLayout { graphs },
    })
}

fn apply_one(document: &mut Document, graphs: &mut Graphs, op: &DraftOperation) -> Result<()> {
    macro_rules! at {
        ($op:expr) => {
            GraphEdit::open(document, graphs, $op.graph.as_deref())?
        };
    }
    match op {
        DraftOperation::SetWorkflow(op) => set_workflow(document, op),
        DraftOperation::AddNode(op) => at!(op).add_node(&op.id, &op.node),
        DraftOperation::InsertNode(op) => at!(op).insert_node(&op.id, &op.node, op.edge),
        DraftOperation::UpdateNode(op) => at!(op).update_node(op),
        DraftOperation::ChangeType(op) => at!(op).change_type(&op.id, &op.r#type),
        DraftOperation::RenameNode(op) => at!(op).rename_node(&op.id, &op.to),
        DraftOperation::RemoveNode(op) => at!(op).remove_node(&op.id, op.detach == Some(true)),
        DraftOperation::MoveNode(op) => at!(op).move_node(&op.id, op.before.as_deref()),
        DraftOperation::AddEdge(op) => {
            let when = op.when.as_deref();
            at!(op).add_edge(&op.from, &op.to, when, op.label.as_deref())
        }
        DraftOperation::UpdateEdge(op) => at!(op).update_edge(op),
        DraftOperation::RemoveEdge(op) => at!(op).remove_edge(op.index),
        DraftOperation::SetStart(op) => at!(op).set_start(&op.id),
        DraftOperation::Place(op) => at!(op).place(&op.id, op.x, op.y),
        DraftOperation::Unpin(op) => at!(op).unpin(&op.id),
        DraftOperation::Tidy(op) => at!(op).tidy(),
    }
}

fn set_workflow(document: &mut Document, op: &DraftOperationSetWorkflow) -> Result<()> {
    if let Some(name) = &op.name {
        document.set("name", name)?;
    }
    match &op.description {
        Some(Some(description)) => document.set("description", description)?,
        Some(None) => drop(document.delete("description")?),
        None => {}
    }
    // An empty scope is no scope: removing it keeps the file what a person would write.
    set_or_clear(
        document,
        "capabilities",
        &op.capabilities,
        "The workflow's capabilities",
    )?;
    // What Launch work asks for (#1376). Merged, so a comment beside an input that did not
    // change survives; an empty map is no map, as with capabilities.
    set_or_clear(document, "vars", &op.vars, "The workflow's variables")?;
    set_or_clear(document, "inputs", &op.inputs, "The workflow's input descriptions")?;
    set_or_clear(
        document,
        "inputSchema",
        &op.input_schema,
        "The workflow's launch inputs",
    )
}

fn set_or_clear<T: Serialize>(document: &Document, key: &str, value: &Option<Option<T>>, what: &str) -> Result<()> {
    let Some(value) = value else { return Ok(()) };
    match value.as_ref().map(js::to_value) {
        Some(Json::Object(fields)) if !fields.is_empty() => {
            set_preserving(document, &[], key, &Json::Object(fields), what)
        }
        _ => delete_preserving(document, &[], key, what),
    }
}

/// One graph of the draft, being edited.
struct GraphEdit<'a> {
    document: &'a mut Document,
    graphs: &'a mut Graphs,
    prefix: Vec<Key>,
    nodes: YamlMap,
    /// The key its layout is filed under.
    key: String,
}

impl<'a> GraphEdit<'a> {
    fn open(document: &'a mut Document, graphs: &'a mut Graphs, path: Option<&[DraftGraphStep]>) -> Result<Self> {
        let path = path.unwrap_or_default();
        let prefix = graph_prefix(document, path)?;
        let nodes = map_at(document, &below(&prefix, &path!["nodes"]))?;
        Ok(Self {
            document,
            graphs,
            prefix,
            nodes,
            key: draft_graph_key(path),
        })
    }

    fn at(&self, rest: &[Key]) -> Vec<Key> {
        below(&self.prefix, rest)
    }

    fn require_node(&self, id: &str) -> Result<()> {
        if self.nodes.has(id) {
            Ok(())
        } else {
            Err(invalid(format!("There is no node named '{id}'.")))
        }
    }

    fn require_free(&self, id: &str) -> Result<()> {
        if self.nodes.has(id) {
            Err(invalid(format!("A node named '{id}' already exists.")))
        } else {
            Ok(())
        }
    }

    fn index_of(&self, id: &str) -> Option<usize> {
        let key = Key::from(id);
        self.nodes.borrow().items.iter().position(|item| item.has_key(&key))
    }

    fn optional_edges(&self) -> Option<YamlSeq> {
        match self.document.get_in(&self.at(&path!["edges"])) {
            Some(Node::Seq(edges)) => Some(edges),
            _ => None,
        }
    }

    fn edges(&mut self) -> Result<YamlSeq> {
        if let Some(edges) = self.optional_edges() {
            return Ok(edges);
        }
        let edges = self.document.create_node(Value::Array(Vec::new()));
        let at = self.at(&path!["edges"]);
        self.document.set_in(&at, edges)?;
        self.optional_edges()
            .ok_or_else(|| OrreryError::plain("the new edge list is not in the document"))
    }

    fn has_start(&self) -> bool {
        self.nodes.borrow().items.iter().any(|item| match &item.value {
            Node::Map(node) => text_at(node.get("type")).as_deref() == Some("start"),
            _ => false,
        })
    }

    fn add_node(&mut self, id: &str, node: &IndexMap<String, Json>) -> Result<()> {
        self.require_free(id)?;
        if node.get("type").and_then(Json::as_str) == Some("start") && self.has_start() {
            return Err(invalid("A graph has exactly one start node."));
        }
        // Appended keeping the file's rhythm: a blank line before it when the others have one.
        let value: Object = node.iter().collect();
        let pair = self.document.create_pair(id, value);
        let spaced = match self.nodes.borrow().items.last().map(|previous| &previous.key) {
            Some(Node::Scalar(key)) => key.borrow().meta.space_before,
            _ => false,
        };
        if spaced && let Some(mut meta) = pair.key.meta_mut() {
            meta.space_before = true;
        }
        self.nodes.borrow_mut().items.push(pair);
        Ok(())
    }

    fn insert_node(&mut self, id: &str, node: &IndexMap<String, Json>, edge: i64) -> Result<()> {
        self.add_node(id, node)?;
        let edges = self.edges()?;
        let (index, edge) = edge_at(&edges, edge)?;
        let to = value_of(edge.get("to"));
        edge.set("to", id)?;
        let next = self.create_edge(&edges, [("from", Some(id.into())), ("to", to)]);
        edges.borrow_mut().items.insert(index + 1, next);
        Ok(())
    }

    fn update_node(&mut self, op: &DraftOperationUpdateNode) -> Result<()> {
        self.require_node(&op.id)?;
        let at = self.at(&path!["nodes", &op.id]);
        let node = map_at(self.document, &at)?;
        let capabilities = format!("{}'s capabilities", op.id);
        for (field, value) in op.set.iter().flatten() {
            match field.as_str() {
                "type" => return Err(invalid("Change a node's type with changeType.")),
                // A capability scope is edited node by node, so comments and anchors beside the change survive.
                "capabilities" => set_preserving(self.document, &at, field, value, &capabilities)?,
                _ => node.set(field, self.document.create_node(value))?,
            }
        }
        for field in op.unset.iter().flatten() {
            match field.as_str() {
                "type" => return Err(invalid("A node keeps its type.")),
                "capabilities" => delete_preserving(self.document, &at, field, &capabilities)?,
                _ => drop(node.delete(field)),
            }
        }
        Ok(())
    }

    fn change_type(&mut self, id: &str, r#type: &str) -> Result<()> {
        self.require_node(id)?;
        if r#type == "start" {
            return Err(invalid("Add a start node rather than converting one."));
        }
        let node = map_at(self.document, &self.at(&path!["nodes", id]))?;
        Ok(node.set("type", r#type)?)
    }

    fn rename_node(&mut self, id: &str, to: &str) -> Result<()> {
        self.require_node(id)?;
        if id == to {
            return Ok(());
        }
        self.require_free(to)?;
        if let Some(index) = self.index_of(id) {
            let new_key = self.document.create_node(to);
            match &mut self.nodes.borrow_mut().items[index].key {
                Node::Scalar(key) => key.borrow_mut().value = to.into(),
                key => *key = new_key,
            }
        }
        if let Some(edges) = self.optional_edges() {
            for edge in edges.borrow().items.iter().filter_map(Node::as_map) {
                for end in ["from", "to"] {
                    if text_at(edge.get(end)).as_deref() == Some(id) {
                        edge.set(end, to)?;
                    }
                }
            }
        }
        let start = self.at(&path!["start"]);
        if text_at(self.document.get_in(&start)).as_deref() == Some(id) {
            self.document.set_in(&start, to)?;
        }
        // Artifact inputs name the node that produced them; the graph is their namespace.
        for item in &self.nodes.borrow().items {
            rename_from_node(&item.value, id, to);
        }
        if let Some(pins) = self.graphs.get_mut(&self.key)
            && let Some(pin) = pins.get(id).cloned()
        {
            pins.insert(to.to_owned(), pin);
            pins.shift_remove(id);
        }
        Ok(())
    }

    fn remove_node(&mut self, id: &str, detach: bool) -> Result<()> {
        self.require_node(id)?;
        self.nodes.delete(id);
        if detach && let Some(edges) = self.optional_edges() {
            let touches = |edge: &YamlMap| {
                ["from", "to"]
                    .iter()
                    .any(|end| text_at(edge.get(*end)).as_deref() == Some(id))
            };
            edges
                .borrow_mut()
                .items
                .retain(|edge| !edge.as_map().is_some_and(touches));
        }
        self.forget_pin(id);
        Ok(())
    }

    fn move_node(&mut self, id: &str, before: Option<&str>) -> Result<()> {
        self.require_node(id)?;
        if let Some(before) = before {
            self.require_node(before)?;
        }
        if before == Some(id) {
            return Ok(());
        }
        let Some(from) = self.index_of(id) else { return Ok(()) };
        let pair = self.nodes.borrow_mut().items.remove(from);
        let to = before.and_then(|before| self.index_of(before));
        let mut nodes = self.nodes.borrow_mut();
        let to = to.unwrap_or(nodes.items.len());
        nodes.items.insert(to, pair);
        Ok(())
    }

    fn add_edge(&mut self, from: &str, to: &str, when: Option<&str>, label: Option<&str>) -> Result<()> {
        self.require_node(from)?;
        self.require_node(to)?;
        let edges = self.edges()?;
        let fields = [("from", Some(from)), ("to", Some(to)), ("when", when), ("label", label)];
        let edge = self.create_edge(&edges, fields.map(|(name, value)| (name, value.map(Node::from))));
        edges.borrow_mut().items.push(edge);
        Ok(())
    }

    fn update_edge(&mut self, op: &DraftOperationUpdateEdge) -> Result<()> {
        let (_, edge) = edge_at(&self.edges()?, op.index)?;
        for (end, id) in [("from", &op.from), ("to", &op.to)] {
            if let Some(id) = id {
                self.require_node(id)?;
                edge.set(end, id)?;
            }
        }
        for (field, value) in [("when", &op.when), ("label", &op.label)] {
            match value {
                Some(Some(value)) => edge.set(field, value)?,
                Some(None) => drop(edge.delete(field)),
                None => {}
            }
        }
        Ok(())
    }

    fn remove_edge(&mut self, index: i64) -> Result<()> {
        let edges = self.edges()?;
        let (index, _) = edge_at(&edges, index)?;
        edges.borrow_mut().items.remove(index);
        Ok(())
    }

    fn set_start(&mut self, id: &str) -> Result<()> {
        self.require_node(id)?;
        let start = self.at(&path!["start"]);
        Ok(self.document.set_in(&start, id)?)
    }

    fn place(&mut self, id: &str, x: f64, y: f64) -> Result<()> {
        self.require_node(id)?;
        let pin = DraftLayoutGraphs {
            x: number::round(x),
            y: number::round(y),
        };
        self.graphs
            .entry(self.key.clone())
            .or_default()
            .insert(id.to_owned(), pin);
        Ok(())
    }

    fn unpin(&mut self, id: &str) -> Result<()> {
        self.forget_pin(id);
        Ok(())
    }

    fn tidy(&mut self) -> Result<()> {
        self.graphs.shift_remove(&self.key);
        Ok(())
    }

    fn forget_pin(&mut self, id: &str) {
        if let Some(pins) = self.graphs.get_mut(&self.key) {
            pins.shift_remove(id);
        }
    }

    /// A new edge styled like its siblings: a list written in flow maps gets a flow map.
    fn create_edge(&self, siblings: &YamlSeq, fields: impl IntoIterator<Item = (&'static str, Option<Node>)>) -> Node {
        let edge = self.document.create_node(Object::new());
        if let Node::Map(edge) = &edge {
            let mut edge = edge.borrow_mut();
            edge.flow = Some(match siblings.borrow().items.last() {
                Some(Node::Map(last)) => last.borrow().flow == Some(true),
                _ => true,
            });
            for (name, value) in fields {
                let Some(value) = value else { continue };
                let value = match value {
                    Node::Raw(value) => self.document.create_node(value),
                    node => node,
                };
                edge.items.push(Pair::new(self.document.create_node(name), value));
            }
        }
        edge
    }
}

fn below(prefix: &[Key], rest: &[Key]) -> Vec<Key> {
    [prefix, rest].concat()
}

/// The YAML path of a graph: `[]` for the root, `nodes.<id>.body.graph` and the like below it.
fn graph_prefix(document: &Document, path: &[DraftGraphStep]) -> Result<Vec<Key>> {
    let mut prefix = Vec::new();
    for step in path {
        let node = below(&prefix, &path!["nodes", &step.node]);
        let r#type = text_at(document.get_in(&below(&node, &path!["type"])));
        let slot = match (r#type.as_deref(), &step.branch) {
            (Some("loop"), None) if !step.for_each => path!["body", "graph"].to_vec(),
            (Some("parallel"), Some(branch)) => path!["branches", branch, "graph"].to_vec(),
            (Some("parallel"), None) if step.for_each => path!["forEach", "body", "graph"].to_vec(),
            _ => return Err(invalid(format!("'{}' has no inline graph there.", step.node))),
        };
        prefix = below(&node, &slot);
        if !matches!(document.get_in(&below(&prefix, &path!["nodes"])), Some(Node::Map(_))) {
            let message = format!("'{}' runs another workflow, not an inline graph.", step.node);
            return Err(invalid(message));
        }
    }
    Ok(prefix)
}

fn edge_at(edges: &YamlSeq, index: i64) -> Result<(usize, YamlMap)> {
    let at = usize::try_from(index).ok();
    match at.and_then(|at| Some((at, edges.borrow().items.get(at)?.as_map()?.clone()))) {
        Some(found) => Ok(found),
        None => Err(invalid(format!("There is no edge {index}."))),
    }
}

/// `map.get(key)`: a scalar's value, or the node when it is not a scalar. A null is nothing there.
fn value_of(node: Option<Node>) -> Option<Node> {
    match node? {
        Node::Scalar(scalar) => {
            let value = scalar.borrow().value.clone();
            (!value.is_nullish()).then(|| value.into())
        }
        node => Some(node),
    }
}

/// The string at a place in the document.
pub(super) fn text_at(node: Option<Node>) -> Option<String> {
    node?.as_string()
}

fn rename_from_node(value: &Node, from: &str, to: &str) {
    match value {
        Node::Map(map) => {
            for item in &map.borrow().items {
                let key = item.key.as_string();
                match (key.as_deref(), &item.value) {
                    (Some("graph"), _) => {}
                    (Some("fromNode"), Node::Scalar(node)) if node.borrow().value.as_str() == Some(from) => {
                        node.borrow_mut().value = to.into();
                    }
                    (_, value) => rename_from_node(value, from, to),
                }
            }
        }
        Node::Seq(seq) => seq
            .borrow()
            .items
            .iter()
            .for_each(|item| rename_from_node(item, from, to)),
        _ => {}
    }
}
