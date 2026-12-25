use orrery_core::plan::{
    DependencyGraph, GraphEdge, PathInfo, build_dependency_graph, critical_path, drop_cycle_closing_edges, find_cycles,
    longest_downstream_paths, topological_waves, transitive_downstream,
};
use orrery_model::{Dependency, DependencyType};
use pretty_assertions::assert_eq;
use serde_json::json;

use super::dep;

const ITEMS: [&str; 5] = ["a", "b", "c", "d", "e"];
const ORDERING: &[DependencyType] = &[DependencyType::Blocks, DependencyType::Soft];

fn deps(more: impl IntoIterator<Item = Dependency>) -> Vec<Dependency> {
    let mut deps = vec![
        dep("b", "a", json!({})),
        dep("c", "b", json!({})),
        dep("d", "a", json!({})),
        dep("e", "d", json!({ "type": "soft" })),
    ];
    deps.extend(more);
    deps
}

fn graph(slugs: &[&str], dependencies: &[Dependency]) -> DependencyGraph {
    let nodes: Vec<String> = slugs.iter().map(|slug| format!("wi_{slug}")).collect();
    build_dependency_graph(&nodes, dependencies, ORDERING)
}

fn whole(_: &GraphEdge) -> f64 {
    1.0
}

fn none(_: &GraphEdge) -> f64 {
    0.0
}

fn info(length: f64, path: &[&str]) -> PathInfo {
    PathInfo {
        length,
        path: path.iter().map(|slug| format!("wi_{slug}")).collect(),
    }
}

fn weights(list: &'static [(&str, f64)]) -> impl Fn(&str) -> f64 {
    move |id| {
        list.iter()
            .find(|(own, _)| *own == id)
            .map_or(1.0, |(_, weight)| *weight)
    }
}

fn dropped(edges: &[GraphEdge]) -> Vec<&str> {
    edges.iter().map(|edge| edge.dependency_id.as_str()).collect()
}

#[test]
fn layers_into_waves_and_finds_dependents() {
    let g = graph(&ITEMS, &deps([]));
    assert_eq!(
        topological_waves(&g).waves,
        [vec!["wi_a"], vec!["wi_b", "wi_d"], vec!["wi_c", "wi_e"]]
    );
    let mut downstream = Vec::from_iter(transitive_downstream(&g, "wi_a"));
    downstream.sort();
    assert_eq!(downstream, ["wi_b", "wi_c", "wi_d", "wi_e"]);
    assert!(find_cycles(&g).is_empty());
}

#[test]
fn computes_the_critical_path_from_estimates() {
    let g = graph(&ITEMS, &deps([]));
    let paths = longest_downstream_paths(&g, weights(&[("wi_b", 3.0)]), whole, none);
    assert_eq!(critical_path(&paths), info(5.0, &["a", "b", "c"]));
    // A node with no dependents is a chain of one, so a lone heavy item can be the critical path.
    assert_eq!(paths["wi_c"], info(1.0, &["c"]));
}

#[test]
fn charges_an_overlapping_edge_only_part_of_the_upstream_weight() {
    // c waits for b's spec: c can start partway through b, so the chain is not a + b + c.
    let g = graph(
        &ITEMS,
        &[dep("b", "a", json!({})), dep("c", "b", json!({ "stage": "spec" }))],
    );
    let weight = weights(&[("wi_a", 1.0), ("wi_b", 4.0), ("wi_c", 3.0)]);
    let lag = |edge: &GraphEdge| if edge.stage.is_some() { 0.5 } else { 1.0 };
    let paths = longest_downstream_paths(&g, &weight, lag, none);
    assert_eq!(critical_path(&paths), info(6.0, &["a", "b", "c"])); // 1 + 0.5*4 + 3
    let paths = longest_downstream_paths(&g, &weight, whole, none);
    assert_eq!(critical_path(&paths), info(8.0, &["a", "b", "c"]));
    // When the overlapped chain is lighter than the node itself, the node stands alone (c finishes before b does).
    let paths = longest_downstream_paths(&g, &weight, none, none);
    assert_eq!(paths["wi_b"], info(4.0, &["b"]));
}

#[test]
fn overlaps_the_dependents_early_phases_with_a_later_phase_edge() {
    // c needs b only by its build phase: c starts alongside b, and only the part of c from build on waits.
    let g = graph(
        &ITEMS,
        &[
            dep("b", "a", json!({})),
            dep("c", "b", json!({ "requiredBy": "build" })),
        ],
    );
    let required: Vec<Option<&str>> = g.edges.iter().map(|edge| edge.required_by.as_deref()).collect();
    assert_eq!(required, [None, Some("build")]);
    let weight = weights(&[("wi_a", 1.0), ("wi_b", 4.0), ("wi_c", 2.0)]);
    let lead = |edge: &GraphEdge| if edge.required_by.is_some() { 0.5 } else { 0.0 };
    // a + max(c, b + the second half of c) = 1 + (4 + 1).
    let paths = longest_downstream_paths(&g, &weight, whole, lead);
    assert_eq!(critical_path(&paths), info(6.0, &["a", "b", "c"]));
    let paths = longest_downstream_paths(&g, &weight, whole, none);
    assert_eq!(critical_path(&paths), info(7.0, &["a", "b", "c"]));
    // A lead longer than the wait hides the upstream entirely: the chain costs no more than c alone.
    let short = weights(&[("wi_a", 1.0), ("wi_b", 0.5), ("wi_c", 2.0)]);
    let paths = longest_downstream_paths(&g, short, whole, lead);
    assert_eq!(paths["wi_b"], info(2.0, &["b", "c"]));
    // Lag and lead combine: c needs b's spec (half of b) by a phase a quarter into c.
    let long = weights(&[("wi_a", 1.0), ("wi_b", 4.0), ("wi_c", 6.0)]);
    let paths = longest_downstream_paths(&g, long, |_| 0.5, |_| 0.25);
    assert_eq!(paths["wi_b"], info(6.5, &["b", "c"])); // 6 + (0.5 * 4 - 0.25 * 6), not b + c
}

#[test]
fn holds_a_later_phase_dependent_until_its_upstream_starts() {
    // b waits for all of a; c needs b only by its build phase, halfway in. b runs 10..11, and the
    // scheduler does not dispatch c before b is underway, so c runs 10..20 (its build half from 15 on
    // is past b's finish). Starting c at 6 to meet b's finish at its halfway point would occupy a slot
    // with an item the dispatch rule still holds.
    let g = graph(
        &ITEMS,
        &[
            dep("b", "a", json!({})),
            dep("c", "b", json!({ "requiredBy": "build" })),
        ],
    );
    let weight = weights(&[("wi_a", 10.0), ("wi_b", 1.0), ("wi_c", 10.0)]);
    let lead = |edge: &GraphEdge| if edge.required_by.is_some() { 0.5 } else { 0.0 };
    let paths = longest_downstream_paths(&g, weight, whole, lead);
    assert_eq!(critical_path(&paths), info(20.0, &["a", "b", "c"]));
}

#[test]
fn drops_the_soft_edges_that_close_a_cycle_keeping_the_required_ones() {
    let g = graph(&ITEMS, &deps([dep("a", "e", json!({ "type": "soft" }))]));
    assert_eq!(find_cycles(&g), [["wi_a", "wi_e", "wi_d"]]); // edge order: a waits for e waits for d waits for a
    let relaxed = drop_cycle_closing_edges(g, &[DependencyType::Soft]);
    assert_eq!(dropped(&relaxed.dropped), ["dep_a_e"]);
    assert!(find_cycles(&relaxed.graph).is_empty());
    assert_eq!(
        topological_waves(&relaxed.graph).waves,
        [vec!["wi_a"], vec!["wi_b", "wi_d"], vec!["wi_c", "wi_e"]]
    );
    // A cycle made only of required edges survives untouched.
    let hard = drop_cycle_closing_edges(
        graph(&ITEMS, &deps([dep("a", "c", json!({}))])),
        &[DependencyType::Soft],
    );
    assert!(hard.dropped.is_empty());
    assert_eq!(find_cycles(&hard.graph), [["wi_a", "wi_c", "wi_b"]]);
}

#[test]
fn detects_cycles_and_keeps_the_rest_schedulable() {
    let g = graph(&ITEMS, &deps([dep("a", "c", json!({}))]));
    assert_eq!(find_cycles(&g), [["wi_a", "wi_c", "wi_b"]]);
    // Same ring, different input order: still reported from the smallest id, in edge order.
    let ring = [
        dep("a", "c", json!({})),
        dep("c", "b", json!({})),
        dep("b", "a", json!({})),
    ];
    assert_eq!(find_cycles(&graph(&["c", "b", "a"], &ring)), [["wi_a", "wi_c", "wi_b"]]);
    let mut waves = topological_waves(&g);
    assert!(waves.waves.is_empty()); // d and e sit behind the cycle
    waves.cyclic.sort();
    assert_eq!(waves.cyclic, ["wi_a", "wi_b", "wi_c", "wi_d", "wi_e"]);
}

#[test]
fn reports_a_self_loop_as_a_cycle_of_one_and_drops_a_soft_one_like_any_other_closing_hint() {
    let g = graph(&["a", "b"], &[dep("a", "a", json!({})), dep("b", "a", json!({}))]);
    assert_eq!(find_cycles(&g), [["wi_a"]]);
    let waves = topological_waves(&g);
    assert!(waves.waves.is_empty());
    assert_eq!(waves.cyclic, ["wi_a", "wi_b"]); // b sits behind the loop
    assert_eq!(Vec::from_iter(transitive_downstream(&g, "wi_a")), ["wi_b"]);
    // A `blocks` loop is not a hint.
    assert!(drop_cycle_closing_edges(g, &[DependencyType::Soft]).dropped.is_empty());
    let soft = graph(&["a"], &[dep("a", "a", json!({ "type": "soft" }))]);
    let soft = drop_cycle_closing_edges(soft, &[DependencyType::Soft]);
    assert_eq!(dropped(&soft.dropped), ["dep_a_a"]);
    assert!(find_cycles(&soft.graph).is_empty());
}

#[test]
fn keeps_a_cycle_out_of_the_critical_path_without_losing_the_chains_around_it() {
    // root <- a <-> b <- leaf, plus an unrelated solo <- tail chain ("x <- y": y waits for x).
    let g = graph(
        &["root", "a", "b", "leaf", "solo", "tail"],
        &[
            dep("a", "root", json!({})),
            dep("a", "b", json!({})),
            dep("b", "a", json!({})),
            dep("leaf", "b", json!({})),
            dep("tail", "solo", json!({})),
        ],
    );
    assert_eq!(find_cycles(&g), [["wi_a", "wi_b"]]);
    let paths = longest_downstream_paths(&g, |_| 1.0, whole, none);
    assert_eq!(paths["wi_a"], info(0.0, &[]));
    assert_eq!(paths["wi_b"], info(0.0, &[]));
    // Upstream of the loop the chain stops where the loop begins; downstream of it an item is a chain of one.
    assert_eq!(paths["wi_root"], info(1.0, &["root"]));
    assert_eq!(paths["wi_leaf"], info(1.0, &["leaf"]));
    assert_eq!(critical_path(&paths), info(2.0, &["solo", "tail"]));
    let waves = topological_waves(&g);
    assert_eq!(waves.waves, [vec!["wi_root", "wi_solo"], vec!["wi_tail"]]);
    assert_eq!(waves.cyclic, ["wi_a", "wi_b", "wi_leaf"]);
}
