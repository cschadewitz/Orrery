//! What a caller is told when the file-backed document store fails around its commit point (#338):
//! before the rename nothing is committed and retrying is safe; a failed rename is reported as an
//! uncertain outcome; a failure after the rename (cache fingerprint, lock release) does not turn a
//! committed write into an error.

use orrery_base::{ErrorCode, Json, OrreryError, json};
use orrery_store::{
    ConditionalWriteResult, DocumentStore, JsonFileDocumentStore, VersionedDocumentStore, document_version,
};
use pretty_assertions::assert_eq;

use crate::support::{Doc, TempDir, assert_code, at, doc, doc_store, docs, docs_on_disk, fail_after, fail_once, under};

async fn store(dir: &TempDir) -> (JsonFileDocumentStore<Doc>, String) {
    let file = dir.join("docs.json");
    let store = doc_store(&file);
    store.put(doc("x", 0)).await.unwrap();
    (store, file)
}

fn version(n: i64) -> String {
    document_version(&doc("x", n))
}

fn written(n: i64) -> ConditionalWriteResult<Doc> {
    ConditionalWriteResult::Written(Some(version(n)))
}

fn details(error: &OrreryError) -> Json {
    Json::Object(error.details().unwrap().clone())
}

#[tokio::test(flavor = "local")]
async fn a_failure_before_the_rename_is_the_plain_error_nothing_is_committed_and_a_retry_succeeds() {
    let dir = TempDir::new();
    let (store, file) = store(&dir).await;
    let _fault = fail_once("open", under(dir.path(), ".tmp"));
    let error = store.put_if_version(doc("x", 1), Some(&version(0))).await.unwrap_err();
    assert_eq!(error.errno(), Some("EIO"));
    assert!(!error.is(ErrorCode::StoreWrite));
    assert_eq!(docs_on_disk(&file), docs(&[("x", 0)]));
    let retried = store.put_if_version(doc("x", 1), Some(&version(0))).await.unwrap();
    assert_eq!(retried, written(1));
}

#[tokio::test(flavor = "local")]
async fn a_rename_that_fails_without_renaming_is_reported_as_uncertain() {
    let dir = TempDir::new();
    let (store, file) = store(&dir).await;
    let _fault = fail_once("rename", under(dir.path(), ".tmp"));
    let error = assert_code(store.put(doc("x", 1)).await, ErrorCode::StoreWrite);
    assert_eq!(details(&error), json!({ "file": file, "outcome": "uncertain" }));
    assert_eq!(docs_on_disk(&file), docs(&[("x", 0)]));
    assert_eq!(store.get("x").await.unwrap(), Some(doc("x", 0)));
}

#[tokio::test(flavor = "local")]
async fn a_rename_that_lands_and_then_errors_is_uncertain_too_and_a_re_read_shows_what_landed() {
    let dir = TempDir::new();
    let (store, file) = store(&dir).await;
    let _fault = fail_after("rename", under(dir.path(), ".tmp"), |call| {
        std::fs::rename(call.path, call.dest.unwrap()).unwrap();
    });
    let put = store.put_if_version(doc("x", 1), Some(&version(0))).await;
    let error = assert_code(put, ErrorCode::StoreWrite);
    assert_eq!(details(&error), json!({ "file": file, "outcome": "uncertain" }));
    // Re-reading before retrying is what makes the retry safe: the write did land.
    let now = store.get_versioned("x").await.unwrap().unwrap();
    assert_eq!((now.doc, now.version), (doc("x", 1), version(1)));
    assert!(!store.put_if_version(doc("x", 1), Some(&version(0))).await.unwrap().ok());
}

#[tokio::test(flavor = "local")]
async fn a_fingerprint_refresh_failing_after_the_rename_keeps_the_committed_result() {
    let dir = TempDir::new();
    let (store, file) = store(&dir).await;
    // Only the stat taken once the new content is in place fails.
    let fault = fail_once("stat", {
        let file = file.clone();
        move |path: &str| path == file && docs_on_disk(&file) == docs(&[("x", 1)])
    });
    let result = store.put_if_version(doc("x", 1), Some(&version(0))).await.unwrap();
    assert_eq!(result, written(1));
    assert!(fault.happened());
    assert_eq!(docs_on_disk(&file), docs(&[("x", 1)]));
    assert_eq!(store.get("x").await.unwrap(), Some(doc("x", 1)));
}

#[tokio::test(flavor = "local")]
async fn a_lock_release_failing_after_the_rename_keeps_the_committed_result() {
    let dir = TempDir::new();
    let (store, file) = store(&dir).await;
    let lock = format!("{file}.lock");
    // Neither way to release works: moving the lock aside, or removing its token.
    let aside = fail_once("rename", at(&lock));
    let token = fail_once("unlink", under(&lock, ".json"));
    let result = store.put_if_version(doc("x", 1), Some(&version(0))).await.unwrap();
    assert_eq!(result, written(1));
    assert!(aside.happened() && token.happened());
    assert_eq!(docs_on_disk(&file), docs(&[("x", 1)]));
    // The lock this process could not release is left for the operator, as any stale lock is.
    std::fs::remove_dir_all(lock).unwrap();
    assert_eq!(store.get("x").await.unwrap(), Some(doc("x", 1)));
}
