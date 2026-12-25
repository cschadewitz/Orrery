//! Immutable blob publication: repeat writes cannot expose partial bytes or destroy shared content.

use futures_util::future::join_all;
use orrery_base::{ErrorCode, json};
use orrery_js::json as js;
use orrery_store::{ArtifactQuery, ArtifactStore, FileArtifactStore};
use pretty_assertions::assert_eq;

use crate::support::{
    TempDir, artifact, artifact_with, assert_code, child, child_role, names_in, read, snapshot, write,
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
        file: format!("{blobs}/{}", artifact("any", BODY).content_hash()),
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
    assert_eq!(names_in(&f.blobs), [artifact("any", BODY).content_hash()]);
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
        assert!(a.unwrap().status.success() && b.unwrap().status.success());
        let records = f.store.list(ArtifactQuery::default()).await.unwrap();
        assert_eq!(records.len(), if seed { 21 } else { 20 });
        for record in records {
            assert_eq!(f.store.bytes(record.id()).await.unwrap(), BODY);
        }
        assert_eq!(names_in(&f.blobs), [artifact("any", BODY).content_hash()]);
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
        let hash = json!(artifact("any", BODY).content_hash());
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
