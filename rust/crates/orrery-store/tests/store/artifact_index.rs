//! Artifact index writes are shared across instances and survive a torn tail (#102).

use futures_util::future::join_all;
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
