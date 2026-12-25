//! Commit boundaries of compare-and-swap in the file-backed document store (#338): a conditional
//! write's outcome must describe state the file actually committed, even when it is queued between
//! unconditional writes on the same handle, and a failed write must reject every mutation it
//! carried without resurrecting any of them later.

use orrery_store::{
    ConditionalWriteResult, DocumentStore, VersionedDocument, VersionedDocumentStore, document_version,
};
use pretty_assertions::assert_eq;

use crate::support::{Doc, TempDir, doc, doc_store, docs, docs_on_disk};

fn version(n: i64) -> String {
    document_version(&doc("x", n))
}

fn written(n: i64) -> ConditionalWriteResult<Doc> {
    ConditionalWriteResult::Written(Some(version(n)))
}

/// `x` in the file right now, read without waiting so no later write can land first.
fn committed(file: &str) -> Option<Doc> {
    docs_on_disk(file).into_iter().find(|doc| doc.id == "x")
}

#[tokio::test(flavor = "local")]
async fn a_successful_cas_reports_the_version_its_own_write_committed_not_one_a_later_queued_put_replaced() {
    let dir = TempDir::new();
    let file = dir.join("docs.json");
    let store = doc_store(&file);
    store.put(doc("x", 0)).await.unwrap();
    let base = version(1);
    let (first, (result, at_resolution), last) = futures_util::join!(
        store.put(doc("x", 1)),
        async {
            let result = store.put_if_version(doc("x", 2), Some(&base)).await.unwrap();
            (result, committed(&file))
        },
        store.put(doc("x", 3)),
    );
    first.and(last).unwrap();
    assert_eq!(result, written(2));
    assert_eq!(at_resolution, Some(doc("x", 2)));
    assert_eq!(store.get("x").await.unwrap(), Some(doc("x", 3)));
}

#[tokio::test(flavor = "local")]
async fn a_conflict_reports_the_committed_current_document_not_an_intermediate_one() {
    let dir = TempDir::new();
    let file = dir.join("docs.json");
    let store = doc_store(&file);
    store.put(doc("x", 0)).await.unwrap();
    let base = version(0);
    let (first, (result, at_resolution), last) = futures_util::join!(
        store.put(doc("x", 1)),
        async {
            let result = store.put_if_version(doc("x", 5), Some(&base)).await.unwrap();
            (result, committed(&file))
        },
        store.put(doc("x", 3)),
    );
    first.and(last).unwrap();
    let current = Some(VersionedDocument {
        doc: doc("x", 1),
        version: version(1),
    });
    assert_eq!(result, ConditionalWriteResult::Conflict { current });
    assert_eq!(at_resolution, Some(doc("x", 1)));
    assert_eq!(store.get("x").await.unwrap(), Some(doc("x", 3)));
}

#[tokio::test(flavor = "local")]
async fn a_conditional_delete_between_queued_puts_commits_at_its_own_boundary() {
    let dir = TempDir::new();
    let file = dir.join("docs.json");
    let store = doc_store(&file);
    store.put(doc("x", 0)).await.unwrap();
    let base = version(0);
    let ((result, at_resolution), after) = futures_util::join!(
        async {
            let result = store.delete_if_version("x", &base).await.unwrap();
            (result, committed(&file))
        },
        store.put(doc("x", 7)),
    );
    after.unwrap();
    assert_eq!(result, ConditionalWriteResult::Written(None));
    assert_eq!(at_resolution, None);
    assert_eq!(store.get("x").await.unwrap(), Some(doc("x", 7)));
}

#[tokio::test(flavor = "local")]
async fn a_failed_write_rejects_every_queued_put_cas_and_delete_it_carried_and_none_of_them_comes_back() {
    let dir = TempDir::new();
    let file = dir.join("docs.json");
    let store = doc_store(&file);
    store.put(doc("x", 0)).await.unwrap();
    // The collection path becomes a non-empty directory: every read and rename of it fails.
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir_all(format!("{file}/blocker")).unwrap();
    let base = version(0);
    let outcomes = futures_util::join!(
        store.put(doc("a", 1)),
        store.put_if_version(doc("x", 1), Some(&base)),
        store.delete("x"),
        store.delete_if_version("x", &base),
        store.put_many(docs(&[("b", 1), ("c", 1)])),
    );
    assert!(outcomes.0.is_err() && outcomes.1.is_err() && outcomes.2.is_err());
    assert!(outcomes.3.is_err() && outcomes.4.is_err());
    std::fs::remove_dir_all(&file).unwrap();
    store.put(doc("fresh", 1)).await.unwrap();
    assert_eq!(store.list().await.unwrap(), docs(&[("fresh", 1)]));
    assert_eq!(docs_on_disk(&file), docs(&[("fresh", 1)]));
}
