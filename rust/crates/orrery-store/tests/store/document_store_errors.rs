//! Failed document batches must disappear without discarding later mutations (C3-04).

use std::sync::atomic::Ordering;

use orrery_base::ErrorCode;
use orrery_store::{DocumentStore, JsonFileDocumentStore};
use pretty_assertions::assert_eq;

use crate::support::{
    Doc, TempDir, assert_code, at, count, doc, doc_store, docs, docs_on_disk, fail_once, hold_once, under,
};

fn store(dir: &TempDir) -> (JsonFileDocumentStore<Doc>, String) {
    let file = dir.join("docs.json");
    (doc_store(&file), file)
}

#[tokio::test(flavor = "local")]
async fn discards_coalesced_puts_and_deletes_when_the_write_fails_before_the_lock_is_held() {
    for stage in ["directory setup", "lock acquisition", "lock publication"] {
        let dir = TempDir::new();
        let (store, file) = store(&dir);
        let lock = format!("{file}.lock");
        let mut original = docs(&[("shared", 1), ("keep", 2)]);
        store.put_many(original.clone()).await.unwrap();
        let fault = match stage {
            "directory setup" => fail_once("mkdir", at(dir.path())),
            "lock acquisition" => fail_once("mkdir", at(&lock)),
            _ => fail_once("open", under(&lock, ".json")),
        };
        let (opened, _guard) = count("open", under(dir.path(), ".tmp"));
        let results = futures_util::join!(
            store.put_many(docs(&[("shared", 99), ("ghost", 3)])),
            store.delete("keep"),
            store.put(doc("also-ghost", 4)),
        );
        assert!(fault.happened(), "{stage}");
        for result in [results.0, results.1, results.2] {
            assert_eq!(result.unwrap_err().errno(), Some("EIO"), "{stage}");
        }
        // No document temp file was opened: the locked part never ran.
        assert_eq!(opened.load(Ordering::SeqCst), 0);
        assert_eq!(store.get("ghost").await.unwrap(), None);
        assert_eq!(store.list().await.unwrap(), original);
        assert_eq!(docs_on_disk(&file), original);
        // Failed owner publication intentionally leaves an unknown lock, which the lock helper
        // fails closed on. Recover only this test's synthetic directory.
        if stage == "lock publication" {
            std::fs::remove_dir_all(&lock).unwrap();
        }
        store.put(doc("later", 5)).await.unwrap();
        original.push(doc("later", 5));
        assert_eq!(store.list().await.unwrap(), original);
        assert_eq!(docs_on_disk(&file), original);
    }
}

#[tokio::test(flavor = "local")]
async fn preserves_mutations_appended_while_a_failed_batch_is_waiting_for_its_lock() {
    let dir = TempDir::new();
    let (store, file) = store(&dir);
    let original = docs(&[("shared", 1), ("remove", 2)]);
    store.put_many(original.clone()).await.unwrap();
    let lock = format!("{file}.lock");
    // The first hook to answer with an error ends the search, so the hold comes first.
    let first = hold_once("mkdir", at(&lock));
    let _fault = fail_once("mkdir", at(&lock));
    let rejected = tokio::task::spawn_local({
        let store = store.clone();
        async move { store.put_many(docs(&[("shared", 99), ("ghost", 3)])).await }
    });
    first.reached().await;
    let accepted = tokio::task::spawn_local({
        let store = store.clone();
        async move {
            futures_util::try_join!(
                store.put(doc("shared", 4)),
                store.delete("remove"),
                store.put_many(docs(&[("later-a", 5), ("later-b", 6)])),
            )
        }
    });
    tokio::task::yield_now().await;
    let later = hold_once("mkdir", at(&lock));
    first.release();
    assert_eq!(rejected.await.unwrap().unwrap_err().errno(), Some("EIO"));
    later.reached().await;
    assert!(!accepted.is_finished());
    let after = docs(&[("shared", 4), ("later-a", 5), ("later-b", 6)]);
    assert_eq!(store.get("ghost").await.unwrap(), None);
    assert_eq!(store.list().await.unwrap(), after);
    assert_eq!(docs_on_disk(&file), original);
    later.release();
    accepted.await.unwrap().unwrap();
    assert_eq!(doc_store(&file).list().await.unwrap(), after);
}

#[tokio::test(flavor = "local")]
async fn keeps_a_successful_put_pending_until_the_temp_file_is_synced_and_renamed() {
    let dir = TempDir::new();
    let (store, file) = store(&dir);
    store.put(doc("shared", 1)).await.unwrap();
    let sync = hold_once("fsync", under(dir.path(), ".tmp"));
    let (renames, _guard) = count("rename", under(dir.path(), ".tmp"));
    let writing = tokio::task::spawn_local({
        let store = store.clone();
        async move { store.put(doc("shared", 2)).await }
    });
    sync.reached().await;
    assert!(!writing.is_finished());
    assert_eq!(renames.load(Ordering::SeqCst), 0);
    assert_eq!(docs_on_disk(&file), docs(&[("shared", 1)]));
    assert_eq!(store.get("shared").await.unwrap(), Some(doc("shared", 2)));
    sync.release();
    writing.await.unwrap().unwrap();
    assert_eq!(renames.load(Ordering::SeqCst), 1);
    assert_eq!(docs_on_disk(&file), docs(&[("shared", 2)]));
}

#[tokio::test(flavor = "local")]
async fn discards_a_batch_after_a_sync_or_rename_failure_and_permits_an_unrelated_write() {
    for stage in ["fsync", "rename"] {
        let dir = TempDir::new();
        let (store, file) = store(&dir);
        store.put(doc("shared", 1)).await.unwrap();
        let _fault = fail_once(stage, under(dir.path(), ".tmp"));
        let rejected = store.delete("shared").await;
        // Before the rename nothing was committed: the plain error. A failed rename is the commit
        // point itself, so it is reported as an uncertain outcome carrying the cause (#338).
        if stage == "rename" {
            let error = assert_code(rejected, ErrorCode::StoreWrite);
            assert!(error.cause().unwrap().to_string().starts_with("EIO"));
        } else {
            assert_eq!(rejected.unwrap_err().errno(), Some("EIO"));
        }
        assert_eq!(store.get("shared").await.unwrap(), Some(doc("shared", 1)));
        assert_eq!(docs_on_disk(&file), docs(&[("shared", 1)]));
        store.put(doc("later", 2)).await.unwrap();
        assert_eq!(docs_on_disk(&file), docs(&[("shared", 1), ("later", 2)]));
    }
}
