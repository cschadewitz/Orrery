//! Immutable blob publication: repeat writes cannot expose partial bytes or destroy shared content.

use std::sync::{Arc, Mutex};

use futures_util::future::join_all;
use orrery_base::{ErrorCode, json, node_path};
use orrery_js::json as js;
use orrery_store::{ArtifactQuery, ArtifactStore, FileArtifactStore};
use orrery_sys::fs::faults;
use pretty_assertions::assert_eq;

use crate::support::{
    TempDir, artifact, artifact_with, assert_code, at, child, child_role, fail_after, fail_once, names_in, read,
    snapshot, under, write,
};

const BODY: &[u8] = "A shared résumé — complete bytes\n".as_bytes();

struct Fixture {
    dir: TempDir,
    blobs: String,
    file: String,
    store: FileArtifactStore,
}

fn fixture() -> Fixture {
    let dir = TempDir::new();
    let blobs = dir.join("artifacts/blobs");
    Fixture {
        file: node_path::join(&[&blobs, &artifact("any", BODY).content_hash]),
        blobs,
        store: FileArtifactStore::new(dir.path(), None),
        dir,
    }
}

async fn put(store: &FileArtifactStore, id: &str) -> orrery_base::Result<()> {
    store.put(artifact(id, BODY), BODY.to_vec()).await
}

#[tokio::test(flavor = "local")]
async fn a_repeat_publication_does_not_rewrite_the_blob() {
    let f = fixture();
    put(&f.store, "first").await.unwrap();
    let before = snapshot(&f.file);
    put(&f.store, "repeat").await.unwrap();
    assert_eq!(snapshot(&f.file), before);
    assert_eq!(f.store.bytes("repeat").await.unwrap(), BODY);
}

#[tokio::test(flavor = "local")]
async fn rejects_corrupted_reads_and_reuse_without_repairing_or_indexing_the_damaged_blob() {
    for damaged in [Vec::new(), [b"B", &BODY[1..]].concat()] {
        let f = fixture();
        put(&f.store, "first").await.unwrap();
        write(&f.file, &damaged);
        assert_code(f.store.bytes("first").await, ErrorCode::ArtifactInvalid);
        assert_code(f.store.content("first").await, ErrorCode::ArtifactInvalid);
        assert_code(put(&f.store, "repeat").await, ErrorCode::ArtifactInvalid);
        assert_eq!(f.store.get("repeat").await.unwrap(), None);
        assert_eq!(std::fs::read(&f.file).unwrap(), damaged);
    }
}

#[tokio::test(flavor = "local")]
async fn rejects_an_input_hash_mismatch_before_touching_shared_blobs_or_metadata() {
    let f = fixture();
    put(&f.store, "first").await.unwrap();
    let before = snapshot(&f.file);
    let wrong = f.store.put(artifact("wrong", BODY), b"wrong body".to_vec()).await;
    let error = assert_code(wrong, ErrorCode::ArtifactInvalid);
    assert_eq!(
        error.message(),
        "artifact wrong content does not match its SHA-256 hash"
    );
    assert_eq!(error.detail("name"), Some(&json!("wrong")));
    assert_eq!(f.store.get("wrong").await.unwrap(), None);
    assert_eq!(snapshot(&f.file), before);
}

#[tokio::test(flavor = "local")]
async fn concurrent_identical_first_publications_choose_one_immutable_winner_and_retain_every_index_row() {
    let f = fixture();
    let ids: Vec<_> = (0..12).map(|i| format!("concurrent-{i}")).collect();
    let puts = ids.iter().map(|id| {
        let store = FileArtifactStore::new(f.dir.path(), None);
        async move { put(&store, id).await }
    });
    for result in join_all(puts).await {
        result.unwrap();
    }
    assert_eq!(names_in(&f.blobs), [artifact("any", BODY).content_hash]);
    let reopened = FileArtifactStore::new(f.dir.path(), None);
    assert_eq!(reopened.list(ArtifactQuery::default()).await.unwrap().len(), 12);
    for id in &ids {
        assert_eq!(reopened.bytes(id).await.unwrap(), BODY);
    }
}

#[tokio::test(flavor = "local")]
async fn two_real_publishers_retain_shared_bytes_and_every_index_row() {
    if let Some(role) = child_role() {
        let (prefix, dir) = role.split_once(' ').unwrap();
        let store = FileArtifactStore::new(dir, None);
        for i in 0..10 {
            put(&store, &format!("{prefix}-{i}")).await.unwrap();
        }
        return;
    }
    for seed in [false, true] {
        let f = fixture();
        if seed {
            put(&f.store, "first").await.unwrap();
        }
        let before = seed.then(|| snapshot(&f.file));
        let run = |prefix: &str| {
            let name = "artifact_publication::two_real_publishers_retain_shared_bytes_and_every_index_row";
            child(name, &format!("{prefix} {}", f.dir.path())).output()
        };
        let (a, b) = futures_util::join!(run("a"), run("b"));
        for publisher in [a.unwrap(), b.unwrap()] {
            assert!(publisher.status.success(), "{publisher:?}");
        }
        let records = f.store.list(ArtifactQuery::default()).await.unwrap();
        assert_eq!(records.len(), if seed { 21 } else { 20 });
        for record in records {
            assert_eq!(f.store.bytes(&record.id).await.unwrap(), BODY);
        }
        assert_eq!(names_in(&f.blobs), [artifact("any", BODY).content_hash]);
        if let Some(before) = before {
            assert_eq!(snapshot(&f.file), before);
        }
    }
}

#[tokio::test(flavor = "local")]
async fn reports_a_missing_indexed_blob_explicitly_without_substituting_empty_content() {
    let f = fixture();
    put(&f.store, "first").await.unwrap();
    std::fs::remove_file(&f.file).unwrap();
    for error in [
        assert_code(f.store.bytes("first").await, ErrorCode::ArtifactMissing),
        assert_code(f.store.content("first").await, ErrorCode::ArtifactMissing),
    ] {
        assert_eq!(error.message(), "artifact first blob is missing");
        assert_eq!(error.detail("id"), Some(&json!("first")));
        let hash = json!(artifact("any", BODY).content_hash);
        assert_eq!(error.detail("contentHash"), Some(&hash));
    }
}

#[tokio::test(flavor = "local")]
async fn refuses_malformed_hashes_in_existing_index_records_before_reading_a_path() {
    let f = fixture();
    put(&f.store, "first").await.unwrap();
    let index = f.dir.join("artifacts/index.jsonl");
    let bad = artifact_with("unsafe", BODY, json!({ "contentHash": "../../outside" }));
    write(&index, read(&index) + &js::stringify(&bad) + "\n");
    assert_code(f.store.content("unsafe").await, ErrorCode::ArtifactInvalid);
    assert_eq!(f.store.bytes("first").await.unwrap(), BODY);
}

/// Every step of a publication, failing in turn: the staged bytes, their sync, the link, what comes
/// after the link, and the directory's sync.
#[tokio::test(flavor = "local")]
async fn a_failure_at_any_step_leaves_no_new_metadata_and_preserves_previous_good_blobs_and_a_retry_is_safe() {
    const NEXT: &[u8] = b"A different artifact\n";
    for phase in ["write", "file-sync", "link", "after-link", "directory-sync"] {
        if cfg!(windows) && phase == "directory-sync" {
            continue;
        }
        let f = fixture();
        put(&f.store, "first").await.unwrap();
        let before = snapshot(&f.file);
        let next = artifact("next", NEXT);
        let next_file = format!("{}/{}", f.blobs, next.content_hash);
        let staged = under(&f.blobs, ".tmp");
        let fault = match phase {
            "write" => fail_after("write", staged, |call| write(call.path, &NEXT[..4])),
            "file-sync" => fail_once("fsync", staged),
            "link" => fail_once("link", staged),
            "after-link" => fail_after("link", staged, |call| {
                std::fs::hard_link(call.path, call.dest.unwrap()).unwrap();
            }),
            _ => fail_once("fsync", at(&f.blobs)),
        };
        let error = f.store.put(next.clone(), NEXT.to_vec()).await.unwrap_err();
        assert!(fault.happened(), "{phase}");
        assert_eq!(error.errno(), Some("EIO"), "{phase}");
        assert_eq!(f.store.get("next").await.unwrap(), None);
        let reopened = FileArtifactStore::new(f.dir.path(), None);
        assert_eq!(reopened.bytes("first").await.unwrap(), BODY);
        assert_eq!(snapshot(&f.file), before);
        assert!(!names_in(&f.blobs).iter().any(|name| name.ends_with(".tmp")));
        let linked = matches!(phase, "after-link" | "directory-sync");
        assert_eq!(std::fs::read(&next_file).ok().as_deref(), linked.then_some(NEXT));
        f.store.put(next, NEXT.to_vec()).await.unwrap();
        assert_eq!(f.store.bytes("next").await.unwrap(), NEXT);
        assert_eq!(snapshot(&f.file), before);
    }
}

#[tokio::test(flavor = "local")]
async fn verifies_an_eexist_winner_instead_of_indexing_corrupt_bytes() {
    let f = fixture();
    // Another publisher puts its file there first, and it is damaged.
    let _guard = faults::on({
        let staged = under(&f.blobs, ".tmp");
        move |call| {
            if call.syscall == "link" && staged(call.path) {
                write(call.dest.unwrap(), "bad winner");
            }
            None
        }
    });
    assert_code(put(&f.store, "first").await, ErrorCode::ArtifactInvalid);
    assert_eq!(f.store.get("first").await.unwrap(), None);
    assert_eq!(read(&f.file), "bad winner");
}

#[tokio::test(flavor = "local")]
async fn refuses_an_existing_files_sync_failure_without_changing_shared_bytes_or_adding_metadata() {
    let f = fixture();
    put(&f.store, "first").await.unwrap();
    let before = snapshot(&f.file);
    let _fault = fail_once("fsync", at(&f.file));
    assert_eq!(put(&f.store, "repeat").await.unwrap_err().errno(), Some("EIO"));
    assert_eq!(f.store.get("repeat").await.unwrap(), None);
    assert_eq!(snapshot(&f.file), before);
}

#[tokio::test(flavor = "local")]
async fn an_index_failure_leaves_a_reusable_complete_blob_and_a_retry_never_rewrites_it() {
    let f = fixture();
    let _fault = fail_once("open", at(&f.dir.join("artifacts/index.jsonl")));
    assert_eq!(put(&f.store, "first").await.unwrap_err().errno(), Some("EIO"));
    assert_eq!(f.store.get("first").await.unwrap(), None);
    assert_eq!(
        f.store.unreferenced_blobs().await.unwrap(),
        [artifact("any", BODY).content_hash]
    );
    let before = snapshot(&f.file);
    put(&f.store, "first").await.unwrap();
    assert_eq!(f.store.bytes("first").await.unwrap(), BODY);
    assert_eq!(snapshot(&f.file), before);
    assert!(f.store.unreferenced_blobs().await.unwrap().is_empty());
}

#[tokio::test(flavor = "local")]
async fn syncs_staged_bytes_before_linking_and_all_posix_ancestors_before_indexing() {
    let f = fixture();
    let index = f.dir.join("artifacts/index.jsonl");
    let calls = Arc::new(Mutex::new(Vec::new()));
    let _guard = faults::on({
        let (calls, staged, root) = (calls.clone(), under(&f.blobs, ".tmp"), f.dir.path().to_owned());
        move |call| {
            // Other tests sync the shared ancestors too, so only this test's directories count.
            let own = call.path.starts_with(&root);
            let step = match call.syscall {
                "fsync" | "link" if staged(call.path) => format!("{} staged", call.syscall),
                "fsync" if own => call.path.to_owned(),
                "open" if call.path == index => "index".to_owned(),
                _ => return None,
            };
            calls.lock().unwrap().push(step);
            None
        }
    });
    put(&f.store, "first").await.unwrap();
    let mut expected = vec!["fsync staged".to_owned(), "link staged".to_owned()];
    if !cfg!(windows) {
        expected.extend([f.blobs.clone(), f.dir.join("artifacts"), f.dir.path().to_owned()]);
    }
    expected.push("index".to_owned());
    assert_eq!(*calls.lock().unwrap(), expected);
}
