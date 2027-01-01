//! The workflow-version seam.

use futures_util::join;
use orrery_model::WorkflowDefinition;
use pretty_assertions::assert_eq;

use super::*;

fn workflow(version: &str, name: &str) -> WorkflowDefinition {
    typed(json!({
        "id": "flow",
        "name": name,
        "version": version,
        "vars": {},
        "inputs": {},
        "start": "s",
        "nodes": { "s": { "type": "start" }, "e": { "type": "end", "outcome": "success" } },
        "edges": [{ "from": "s", "to": "e" }],
    }))
}

pub async fn the_first_definition_written_for_a_version_wins_even_under_concurrent_writers<B: Backend>() {
    let backend = B::create();
    let store = || backend.stores().workflows;
    let (one, two) = (store(), store());
    let definitions = [workflow("1", "writer0"), workflow("1", "writer1")];
    let (first, second) = join!(one.put(&definitions[0]), two.put(&definitions[1]));
    let (first, second) = (first.unwrap(), second.unwrap());
    assert!(first != second);
    let winner = &definitions[usize::from(second)];
    assert_eq!(store().get("flow", "1").await.unwrap().as_ref(), Some(winner));
    assert!(!store().put(&workflow("1", "late")).await.unwrap());
}

pub async fn lists_versions_in_a_stable_order_and_isolates_readers_from_each_other<B: Backend>() {
    let backend = B::create();
    let store = backend.stores().workflows;
    for version in ["2", "10", "1"] {
        store.put(&workflow(version, "flow")).await.unwrap();
    }
    assert_eq!(store.versions("flow").await.unwrap(), ["1", "10", "2"]);
    assert_eq!(store.versions("other").await.unwrap(), Vec::<String>::new());
    assert_eq!(store.get("flow", "9").await.unwrap(), None);
    let mut read = store.get("flow", "1").await.unwrap().unwrap();
    read.name = "mutated".to_owned();
    assert_eq!(store.get("flow", "1").await.unwrap().unwrap().name, "flow");
}
