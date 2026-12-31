//! Artifact index writes are shared across instances and survive a torn tail (#102).

use futures_util::future::join_all;
use orrery_base::{ErrorCode, json};
use orrery_js::json as js;
use orrery_model::Artifact;
use orrery_store::{ArtifactQuery, ArtifactStore, FileArtifactStore};
use pretty_assertions::assert_eq;

use crate::support::{TempDir, artifact, capture, read, write};

async fn list(store: &FileArtifactStore) -> Vec<Artifact> {
    store.list(ArtifactQuery::default()).await.unwrap()
}

async fn put(store: &FileArtifactStore, id: &str) {
    let body = id.as_bytes();
    store.put(artifact(id, body), body.to_vec()).await.unwrap();
}

#[tokio::test(flavor = "local")]
async fn independent_readers_see_all_concurrent_writes_recover_torn_bytes_and_preserve_the_old_index_schema() {
    let dir = TempDir::new();
    let (logger, warnings) = capture();
    let first = FileArtifactStore::new(dir.path(), Some(logger.clone()));
    let second = FileArtifactStore::new(dir.path(), Some(logger));
    assert!(list(&first).await.is_empty());
    let ids: Vec<_> = (0..30).map(|i| format!("art_{i}")).collect();
    join_all(
        ids.iter()
            .enumerate()
            .map(|(i, id)| put(if i % 2 == 0 { &second } else { &first }, id)),
    )
    .await;
    assert_eq!(list(&first).await.len(), 30);
    assert_eq!(list(&second).await.len(), 30);
    let file = dir.join("artifacts/index.jsonl");
    write(&file, read(&file) + "{\"id\":\"torn");
    assert_eq!(list(&first).await.len(), 30);
    put(&second, "art_after").await;
    assert_eq!(list(&first).await.len(), 31);
    assert_eq!(first.content("art_after").await.unwrap(), "art_after");
    let text = read(&file);
    let rows: Vec<_> = text.lines().map(|line| js::parse(line).unwrap()).collect();
    assert_eq!(rows.len(), 31);
    assert!(rows.iter().all(|row| row.get("seq").is_none()));
    assert!(!warnings.borrow().is_empty());
}

#[tokio::test(flavor = "local")]
async fn never_exposes_valid_json_from_an_append_missing_its_commit_newline() {
    let dir = TempDir::new();
    let store = FileArtifactStore::new(dir.path(), None);
    let ids = async || -> Vec<String> { list(&store).await.iter().map(|own| own.id.to_owned()).collect() };
    put(&store, "art_before").await;
    let file = dir.join("artifacts/index.jsonl");
    write(&file, read(&file) + &js::stringify(&artifact("art_uncommitted", b"x")));
    assert_eq!(store.get("art_uncommitted").await.unwrap(), None);
    assert_eq!(ids().await, ["art_before"]);
    put(&store, "art_after").await;
    assert_eq!(store.get("art_uncommitted").await.unwrap(), None);
    assert_eq!(ids().await, ["art_before", "art_after"]);
}

/// With SQLite: orrery-store-format's `sqlite_store`.
#[tokio::test(flavor = "local")]
async fn refuses_a_record_it_could_not_read_back_and_still_reads_the_others() {
    let dir = TempDir::new();
    let store = FileArtifactStore::new(dir.path(), None);
    put(&store, "art_before").await;
    let mut odd = artifact("art_odd", b"art_odd");
    odd.kind = "Test Report".to_owned();
    let refused = store.put(odd, b"art_odd".to_vec()).await.unwrap_err();
    assert_eq!(refused.code(), &ErrorCode::ArtifactInvalid);
    let issue = "kind: artifact kinds are kebab-case";
    assert_eq!(
        refused.message(),
        format!("artifact art_odd cannot be recorded: {issue}")
    );
    assert_eq!(refused.detail("issues"), Some(&json!([issue])));
    let listed = list(&store).await;
    assert!(listed.iter().map(|artifact| artifact.id.as_str()).eq(["art_before"]));
    assert_eq!(store.content("art_before").await.unwrap(), "art_before");
    // Refused before its body was written.
    assert!(store.unreferenced_blobs().await.unwrap().is_empty());
}
