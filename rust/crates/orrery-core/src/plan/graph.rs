//! Dependency graph algorithms over work items: cycle detection, topological waves, transitive
//! dependents and longest (critical) downstream paths.
//!
//! Edges point from the *dependent* item to the item it waits for (`from` -> `target`), matching
//! `Dependency`. Only work-item targets that are part of the node set become edges; decisions and
//! externals are leaves the scheduler evaluates separately.

use std::collections::{HashMap, HashSet};

use indexmap::{IndexMap, IndexSet};
use orrery_js::string;
use orrery_model::{DEPENDENCY_START_PHASE, Dependency, DependencyStatus, DependencyTarget, DependencyType};

#[derive(Clone, Debug, PartialEq)]
pub struct GraphEdge {
    /// Dependent item.
    pub from: String,
    /// Upstream item the dependent waits for.
    pub to: String,
    pub r#type: DependencyType,
    pub dependency_id: String,
    pub stage: Option<String>,
    /// The dependent's phase that waits on this edge; absent for `start` (the whole item waits).
    pub required_by: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DependencyGraph {
    pub nodes: Vec<String>,
    pub edges: Vec<GraphEdge>,
    /// Edges leaving a node: what it depends on. Indexes into `edges`.
    upstream_of: HashMap<String, Vec<usize>>,
    /// Edges entering a node: who depends on it.
    downstream_of: HashMap<String, Vec<usize>>,
}

impl DependencyGraph {
    fn new(nodes: Vec<String>, edges: Vec<GraphEdge>) -> Self {
        let mut upstream_of: HashMap<String, Vec<usize>> = HashMap::new();
        let mut downstream_of: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, edge) in edges.iter().enumerate() {
            upstream_of.entry(edge.from.clone()).or_default().push(i);
            downstream_of.entry(edge.to.clone()).or_default().push(i);
        }
        Self {
            nodes,
            edges,
            upstream_of,
            downstream_of,
        }
    }

    /// Edges leaving a node: what it depends on.
    pub fn upstream_of<'a>(&'a self, node: &str) -> impl DoubleEndedIterator<Item = &'a GraphEdge> + use<'a> {
        self.upstream_of
            .get(node)
            .into_iter()
            .flatten()
            .map(|i| &self.edges[*i])
    }

    /// Edges entering a node: who depends on it.
    pub fn downstream_of<'a>(&'a self, node: &str) -> impl DoubleEndedIterator<Item = &'a GraphEdge> + use<'a> {
        self.downstream_of
            .get(node)
            .into_iter()
            .flatten()
            .map(|i| &self.edges[*i])
    }
}

/// `ordering_types` are the types of dependency that impose an order: `blocks` and `soft` unless the
/// caller wants only the first.
pub fn build_dependency_graph(
    node_ids: &[String],
    dependencies: &[Dependency],
    ordering_types: &[DependencyType],
) -> DependencyGraph {
    let nodes: IndexSet<&String> = node_ids.iter().collect();
    let mut edges = Vec::new();
    for d in dependencies {
        let DependencyTarget::WorkItem(target) = &d.target else {
            continue;
        };
        if !ordering_types.contains(&d.r#type)
            || !nodes.contains(&d.from)
            || !nodes.contains(&target.work_item_id)
            || d.status == DependencyStatus::Waived
        {
            continue;
        }
        edges.push(GraphEdge {
            from: d.from.clone(),
            to: target.work_item_id.clone(),
            r#type: d.r#type,
            dependency_id: d.id.clone(),
            stage: target.stage.clone().filter(|stage| !stage.is_empty()),
            required_by: Some(d.required_by.clone())
                .filter(|phase| !phase.is_empty() && phase != DEPENDENCY_START_PHASE),
        });
    }
    DependencyGraph::new(nodes.into_iter().cloned().collect(), edges)
}

/// The same graph minus the edges `drop` selects.
pub fn without_edges(graph: &DependencyGraph, drop: impl Fn(&GraphEdge) -> bool) -> DependencyGraph {
    let kept = graph.edges.iter().filter(|edge| !drop(edge)).cloned().collect();
    DependencyGraph::new(graph.nodes.clone(), kept)
}

#[derive(Clone, Debug, PartialEq)]
pub struct RelaxedGraph {
    pub graph: DependencyGraph,
    /// The optional edges that were left out because they closed a cycle.
    pub dropped: Vec<GraphEdge>,
}

/// Drop the edges of a type in `optional` that close a cycle, keeping every other edge (and
/// therefore every cycle the required edges already form).
///
/// Ordering *hints* must never make work unschedulable: a `soft` edge that points back into a
/// `blocks` chain is a preference that cannot be honoured, not a planning error. Edges are
/// considered in input order, so the result is deterministic and earlier hints win.
pub fn drop_cycle_closing_edges(graph: DependencyGraph, optional: &[DependencyType]) -> RelaxedGraph {
    fn reaches(upstream: &HashMap<&str, Vec<&str>>, from: &str, to: &str) -> bool {
        let mut seen = HashSet::new();
        let mut stack = vec![to];
        while let Some(current) = stack.pop() {
            if current == from {
                return true;
            }
            if seen.insert(current) {
                stack.extend(upstream.get(current).into_iter().flatten());
            }
        }
        false
    }

    let mut upstream: HashMap<&str, Vec<&str>> = HashMap::new();
    for edge in graph.edges.iter().filter(|edge| !optional.contains(&edge.r#type)) {
        upstream.entry(&edge.from).or_default().push(&edge.to);
    }
    let mut dropped: Vec<GraphEdge> = Vec::new();
    for edge in graph.edges.iter().filter(|edge| optional.contains(&edge.r#type)) {
        // Can `to` already reach `from` by following upstream edges? Then `from -> to` closes a cycle.
        if reaches(&upstream, &edge.from, &edge.to) {
            dropped.push(edge.clone());
        } else {
            upstream.entry(&edge.from).or_default().push(&edge.to);
        }
    }
    if dropped.is_empty() {
        return RelaxedGraph { graph, dropped };
    }
    let out: HashSet<&str> = dropped.iter().map(|edge| edge.dependency_id.as_str()).collect();
    RelaxedGraph {
        graph: without_edges(&graph, |edge| out.contains(edge.dependency_id.as_str())),
        dropped,
    }
}

/// Strongly connected components with more than one node, plus self-loops (Tarjan).
///
/// Walks with its own stack: a chain of dependencies is as long as the plan, and the program's stack
/// is not.
pub fn find_cycles(graph: &DependencyGraph) -> Vec<Vec<String>> {
    struct Visit<'a> {
        node: &'a str,
        edges: Vec<&'a str>,
        next: usize,
    }
    fn open<'a>(graph: &'a DependencyGraph, node: &'a str) -> Visit<'a> {
        Visit {
            node,
            edges: graph.upstream_of(node).map(|edge| edge.to.as_str()).collect(),
            next: 0,
        }
    }

    let mut index: HashMap<&str, usize> = HashMap::new();
    let mut low: HashMap<&str, usize> = HashMap::new();
    let mut on_stack: HashSet<&str> = HashSet::new();
    let mut stack: Vec<&str> = Vec::new();
    let mut cycles = Vec::new();
    for root in &graph.nodes {
        if index.contains_key(root.as_str()) {
            continue;
        }
        let mut visits = vec![open(graph, root)];
        while let Some(visit) = visits.last_mut() {
            let node = visit.node;
            if visit.next == 0 && !index.contains_key(node) {
                low.insert(node, index.len());
                index.insert(node, index.len());
                stack.push(node);
                on_stack.insert(node);
            }
            if let Some(&to) = visit.edges.get(visit.next) {
                visit.next += 1;
                if !index.contains_key(to) {
                    visits.push(open(graph, to));
                } else if on_stack.contains(to) {
                    low.insert(node, low[node].min(index[to]));
                }
                continue;
            }
            visits.pop();
            if let Some(parent) = visits.last() {
                low.insert(parent.node, low[parent.node].min(low[node]));
            }
            if low[node] == index[node] {
                let mut component = Vec::new();
                while let Some(member) = stack.pop() {
                    on_stack.remove(member);
                    component.push(member);
                    if member == node {
                        break;
                    }
                }
                if component.len() > 1 || graph.upstream_of(node).any(|edge| edge.to == node) {
                    cycles.push(in_edge_order(graph, &component));
                }
            }
        }
    }
    cycles
}

/// Members of a strongly connected component in edge order: starting from the smallest id (so the
/// result does not depend on input order), follow `from -> to` edges inside the component. For a
/// simple cycle that is the ring itself, so `a -> b -> c` reads "a waits for b, which waits for c,
/// which waits for a".
fn in_edge_order(graph: &DependencyGraph, members: &[&str]) -> Vec<String> {
    let inside: HashSet<&str> = members.iter().copied().collect();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut out = Vec::new();
    // Depth first in edge order: the last edge goes on the stack first, and a node counts as seen
    // when it is taken from it.
    let mut stack: Vec<&str> = members
        .iter()
        .copied()
        .min_by(|a, b| string::compare(a, b))
        .into_iter()
        .collect();
    while let Some(node) = stack.pop() {
        if !seen.insert(node) {
            continue;
        }
        out.push(node.to_owned());
        let next: Vec<&str> = graph
            .upstream_of(node)
            .map(|edge| edge.to.as_str())
            .filter(|to| inside.contains(to) && !seen.contains(to))
            .collect();
        stack.extend(next.into_iter().rev());
    }
    out
}

/// Every node reached from `id` over the edges `next` gives, in the order it is found.
fn reachable<'a, I>(id: &'a str, next: impl Fn(&str) -> I) -> IndexSet<String>
where
    I: Iterator<Item = &'a String>,
{
    let mut out = IndexSet::new();
    let mut stack = vec![id];
    while let Some(current) = stack.pop() {
        for node in next(current) {
            if out.insert(node.clone()) {
                stack.push(node);
            }
        }
    }
    out.shift_remove(id);
    out
}

/// Every item that (transitively) depends on `id`.
pub fn transitive_downstream(graph: &DependencyGraph, id: &str) -> IndexSet<String> {
    reachable(id, |node| graph.downstream_of(node).map(|edge| &edge.from))
}

/// Every item `id` (transitively) depends on.
pub fn transitive_upstream(graph: &DependencyGraph, id: &str) -> IndexSet<String> {
    reachable(id, |node| graph.upstream_of(node).map(|edge| &edge.to))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waves {
    /// Layers: everything in wave n depends only on items in waves < n.
    pub waves: Vec<Vec<String>>,
    /// Nodes that could not be layered because they sit in (or behind) a cycle.
    pub cyclic: Vec<String>,
}

/// Kahn layering. Deterministic: nodes keep their input order within a wave.
pub fn topological_waves(graph: &DependencyGraph) -> Waves {
    let mut remaining: IndexMap<&str, usize> = graph
        .nodes
        .iter()
        .map(|node| (node.as_str(), graph.upstream_of(node).count()))
        .collect();
    let mut waves = Vec::new();
    loop {
        let wave: Vec<&str> = remaining
            .iter()
            .filter(|(_, left)| **left == 0)
            .map(|(node, _)| *node)
            .collect();
        if wave.is_empty() {
            break;
        }
        remaining.retain(|_, left| *left > 0);
        for node in &wave {
            for edge in graph.downstream_of(node) {
                if let Some(left) = remaining.get_mut(edge.from.as_str()) {
                    *left -= 1;
                }
            }
        }
        waves.push(wave.into_iter().map(str::to_owned).collect());
    }
    Waves {
        waves,
        cyclic: remaining.into_keys().map(str::to_owned).collect(),
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PathInfo {
    /// Sum of node weights along the heaviest downstream chain starting at (and including) the node.
    pub length: f64,
    pub path: Vec<String>,
}

/// For each node, the heaviest chain of dependents starting at it. The maximum over all nodes is the
/// plan's critical path. Nodes inside cycles get length 0.
///
/// `lag` is the share (0..1) of an upstream node's weight that must elapse before the dependent on
/// an edge can begin: 1 for a plain edge (wait for all of it), less for an edge that allows overlap
/// (a stage-level dependency). `lead` is the share (0..1) of the *dependent's* weight that can run
/// before the edge applies: 0 for an edge the whole item waits on, more for a later-phase edge
/// (`other#build`), where the dependent starts alongside the upstream and only its `build` phase
/// waits.
///
/// A chain through an edge costs
/// `length(dependent) + max(0, lag(edge) * weight(node) - lead(edge) * weight(dependent))`: the
/// dependent's waiting part starts once `lag` of the upstream has elapsed, and the `lead` of the
/// dependent that may run before that overlaps it. The overlap is clamped per edge because a
/// dependent never starts before its upstream does: the scheduler holds a later-phase dependent
/// until the upstream is underway (see `compute_schedule`), so an upstream's own predecessors delay
/// the dependent's start in full. A node alone costs its own weight, so with every lag at 1 and
/// every lead at 0 this is the plain longest path over node weights.
///
/// The entries are in the order the TypeScript finishes them in, which decides a tie in
/// `critical_path`.
pub fn longest_downstream_paths(
    graph: &DependencyGraph,
    weight: impl Fn(&str) -> f64,
    lag: impl Fn(&GraphEdge) -> f64,
    lead: impl Fn(&GraphEdge) -> f64,
) -> IndexMap<String, PathInfo> {
    struct Visit<'a> {
        node: &'a str,
        edges: Vec<&'a GraphEdge>,
        next: usize,
        own: f64,
        length: f64,
        /// The dependent the best chain goes on with.
        via: Option<&'a str>,
    }
    let cyclic: HashSet<String> = find_cycles(graph).into_iter().flatten().collect();
    let share = |v: f64| v.clamp(0.0, 1.0);
    let open = |node| -> Visit<'_> {
        let own = weight(node);
        Visit {
            node,
            edges: graph.downstream_of(node).collect(),
            next: 0,
            own,
            length: own,
            via: None,
        }
    };
    let mut done: IndexMap<String, PathInfo> = IndexMap::new();
    for root in &graph.nodes {
        if done.contains_key(root) {
            continue;
        }
        if cyclic.contains(root) {
            done.insert(root.clone(), PathInfo::default());
            continue;
        }
        let mut visits = vec![open(root)];
        while let Some(visit) = visits.last_mut() {
            if let Some(&edge) = visit.edges.get(visit.next) {
                // No dependent is under way here: that would be a cycle, and those are left out.
                if let Some(dependent) = done.get(&edge.from) {
                    let overlap = share(lag(edge)) * visit.own - share(lead(edge)) * weight(&edge.from);
                    let length = dependent.length + overlap.max(0.0);
                    if length > visit.length {
                        visit.length = length;
                        visit.via = Some(&edge.from);
                    }
                    visit.next += 1;
                } else if cyclic.contains(&edge.from) {
                    done.insert(edge.from.clone(), PathInfo::default());
                } else {
                    visits.push(open(&edge.from));
                }
                continue;
            }
            let mut path = vec![visit.node.to_owned()];
            if let Some(info) = visit.via.and_then(|via| done.get(via)) {
                path.extend(info.path.iter().cloned());
            }
            done.insert(
                visit.node.to_owned(),
                PathInfo {
                    length: visit.length,
                    path,
                },
            );
            visits.pop();
        }
    }
    done
}

pub fn critical_path(paths: &IndexMap<String, PathInfo>) -> PathInfo {
    let mut best = &PathInfo::default();
    for info in paths.values() {
        if info.length > best.length {
            best = info;
        }
    }
    best.clone()
}
