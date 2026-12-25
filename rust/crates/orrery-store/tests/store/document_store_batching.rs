//! Verifies the write-coalescing of `JsonFileDocumentStore` by counting real file rewrites.

use std::sync::atomic::Ordering;

use futures_util::future::join_all;
use orrery_store::{Document as _, DocumentStore};
use pretty_assertions::assert_eq;

use crate::support::{Doc, TempDir, count, doc, doc_store, under};

/// How many times the collection was written while `work` ran.
async fn rewrites(work: impl AsyncFnOnce(&dyn DocumentStore<Doc>)) -> usize {
    let dir = TempDir::new();
    let store = doc_store(&dir.join("docs.json"));
    let (renames, _guard) = count("rename", under(dir.path(), ".tmp"));
    work(&store).await;
    renames.load(Ordering::SeqCst)
}

fn many(count: i64) -> Vec<Doc> {
    (0..count).map(|i| doc(&format!("d{i}"), i)).collect()
}

#[tokio::test(flavor = "local")]
async fn takes_a_very_large_put_many_in_one_write() {
    let written = rewrites(async |store| {
        store.put_many(many(200_000)).await.unwrap();
        assert_eq!(store.list().await.unwrap().len(), 200_000);
    });
    assert_eq!(written.await, 1);
}

#[tokio::test(flavor = "local")]
async fn coalesces_concurrent_puts_into_at_most_two_writes() {
    let written = rewrites(async |store| {
        for result in join_all(many(50).into_iter().map(|doc| store.put(doc))).await {
            result.unwrap();
        }
        assert_eq!(store.list().await.unwrap().len(), 50);
    });
    assert!(written.await <= 2);
}

#[tokio::test(flavor = "local")]
async fn still_writes_once_per_sequential_put() {
    let written = rewrites(async |store| {
        for own in many(2) {
            let id = own.id().to_owned();
            store.put(own).await.unwrap();
            assert!(store.get(&id).await.unwrap().is_some());
        }
    });
    assert_eq!(written.await, 2);
}
