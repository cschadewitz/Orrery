//! The workflow-version store (#179): one file per `(id, version)`, written once. The first definition
//! kept for a version is the one every later reader sees.

use orrery_base::{ErrorCode, json};
use orrery_model::WorkflowDefinition;
use orrery_store::{FileWorkflowVersionStore, InMemoryWorkflowVersionStore, WorkflowVersionStore};
use pretty_assertions::assert_eq;

use crate::support::{TempDir, assert_code, names_in, typed, write};

fn def(version: &str, name: &str) -> WorkflowDefinition {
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

async fn keeps_each_version_once_and_lists_them(store: &dyn WorkflowVersionStore) {
    assert_eq!(store.get("flow", "1").await.unwrap(), None);
    assert_eq!(store.versions("flow").await.unwrap(), [] as [String; 0]);
    assert!(store.put(&def("1", "flow")).await.unwrap());
    // Same version again, different content: the first one stays.
    assert!(!store.put(&def("1", "renamed")).await.unwrap());
    assert!(store.put(&def("2", "flow")).await.unwrap());
    assert_eq!(store.get("flow", "1").await.unwrap(), Some(def("1", "flow")));
    assert_eq!(store.versions("flow").await.unwrap(), ["1", "2"]);
    assert_eq!(store.versions("other").await.unwrap(), [] as [String; 0]);
}

#[tokio::test(flavor = "local")]
async fn memory_keeps_each_version_once_and_lists_them() {
    keeps_each_version_once_and_lists_them(&InMemoryWorkflowVersionStore::new()).await;
}

#[tokio::test(flavor = "local")]
async fn file_keeps_each_version_once_and_lists_them() {
    let dir = TempDir::new();
    keeps_each_version_once_and_lists_them(&FileWorkflowVersionStore::new(dir.path())).await;
    assert_eq!(
        names_in(&dir.join("private-workflows")),
        [".execution-key", "flow@v1.json", "flow@v2.json"]
    );
}

#[tokio::test(flavor = "local")]
async fn file_two_concurrent_puts_of_a_new_version_write_it_exactly_once() {
    let dir = TempDir::new();
    let (a, b) = (
        FileWorkflowVersionStore::new(dir.path()),
        FileWorkflowVersionStore::new(dir.path()),
    );
    let (first, second) = (def("3", "a"), def("3", "b"));
    let (first, second) = tokio::join!(a.put(&first), b.put(&second));
    assert_ne!(first.unwrap(), second.unwrap());
    assert_eq!(
        names_in(&dir.join("private-workflows")),
        [".execution-key", "flow@v3.json"]
    );
}

/// Plain snapshots from before 0.7 are read where they are, and never written again.
#[tokio::test(flavor = "local")]
async fn file_reads_plain_snapshots_from_before_the_protected_ones() {
    for (legacy, marker) in [("workflows", None), ("workflows.sqlite", Some("workflows"))] {
        let dir = TempDir::new();
        std::fs::create_dir(dir.join(legacy)).unwrap();
        if let Some(marker) = marker {
            write(&dir.join(marker), "not a directory");
        }
        let kept = orrery_js::json::stringify(&def("1/a", "kept"));
        write(&dir.join(&format!("{legacy}/flow@v1%2Fa.json")), &kept);
        write(&dir.join(&format!("{legacy}/flow@v2.json")), "{");
        let store = FileWorkflowVersionStore::new(dir.path());
        assert_eq!(store.get("flow", "1/a").await.unwrap(), Some(def("1/a", "kept")));
        assert!(!store.put(&def("1/a", "renamed")).await.unwrap());
        let error = assert_code(store.get("flow", "2").await, ErrorCode::WorkflowInvalid);
        assert_eq!(error.message(), "stored workflow snapshot is invalid");
        assert!(store.put(&def("3", "new")).await.unwrap());
        assert_eq!(store.versions("flow").await.unwrap(), ["1/a", "2", "3"]);
        assert_eq!(names_in(&dir.join(legacy)), ["flow@v1%2Fa.json", "flow@v2.json"]);
    }
}
