//! The artifact seam.

use std::cell::Cell;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_core::util::hash::sha256_bytes;
use orrery_model::Artifact;
use orrery_store::{ArtifactQuery, ArtifactStore as _, FileArtifactStore};
use pretty_assertions::assert_eq;

use super::*;

fn artifact(id: &str, body: &[u8]) -> Artifact {
    artifact_with(id, body, "spec", "run_1")
}

fn artifact_with(id: &str, body: &[u8], kind: &str, run_id: &str) -> Artifact {
    typed(json!({
        "id": id,
        "kind": kind,
        "name": id,
        "mediaType": "text/plain",
        "contentHash": sha256_bytes(body),
        "size": body.len(),
        "version": 1,
        "producedBy": { "runId": run_id },
        "parents": [],
        "data": {},
        "createdAt": "t",
    }))
}

fn ids(artifacts: &[Artifact]) -> Vec<&str> {
    artifacts.iter().map(|artifact| &*artifact.id).collect()
}

pub async fn round_trips_text_and_binary_bodies_and_queries_the_index<B: Backend>() {
    let backend = B::create();
    let store = backend.stores().artifacts;
    let png = [0x89, 0x50, 0x4e, 0x47, 0xff, 0xfe, 0x00];
    store.put(artifact("art_t", b"hello"), b"hello".to_vec()).await.unwrap();
    let image = artifact_with("art_b", &png, "image", "run_2");
    store.put(image, png.to_vec()).await.unwrap();
    let reader = backend.stores().artifacts;
    assert_eq!(reader.content("art_t").await.unwrap(), "hello");
    assert_eq!(reader.bytes("art_b").await.unwrap(), png);
    let text = |text: &str| Some(text.to_owned());
    let all = ArtifactQuery::default;
    let images = ArtifactQuery {
        kind: text("image"),
        ..all()
    };
    assert_eq!(ids(&reader.list(images).await.unwrap()), ["art_b"]);
    let of_run = ArtifactQuery {
        run_id: text("run_1"),
        ..all()
    };
    assert_eq!(ids(&reader.list(of_run).await.unwrap()), ["art_t"]);
    let named = ArtifactQuery {
        name: text("art_t"),
        ..all()
    };
    assert_eq!(ids(&reader.list(named).await.unwrap()), ["art_t"]);
}

pub async fn a_missing_artifact_is_artifact_missing<B: Backend>() {
    let backend = B::create();
    let store = backend.stores().artifacts;
    assert_eq!(store.get("art_none").await.unwrap(), None);
    refused(store.content("art_none").await, ErrorCode::ArtifactMissing);
}

pub async fn a_re_put_is_idempotent_and_identical_bodies_share_one_blob<B: Backend>() {
    let backend = B::create();
    let store = backend.stores().artifacts;
    for id in ["art_1", "art_1", "art_2"] {
        store.put(artifact(id, b"same"), b"same".to_vec()).await.unwrap();
    }
    let listed = store.list(ArtifactQuery::default()).await.unwrap();
    assert_eq!(ids(&listed), ["art_1", "art_2"]);
    assert_eq!(store.content("art_2").await.unwrap(), "same");
}

pub async fn refuses_a_body_that_does_not_match_its_content_hash_indexing_nothing<B: Backend>() {
    if !offers::<B>(StoreCapability::ArtifactVerifiedContent) {
        return;
    }
    let backend = B::create();
    let store = backend.stores().artifacts;
    let put = store.put(artifact("art_x", b"claimed"), b"actual".to_vec()).await;
    refused(put, ErrorCode::ArtifactInvalid);
    assert_eq!(store.get("art_x").await.unwrap(), None);
    assert_eq!(store.list(ArtifactQuery::default()).await.unwrap(), []);
}

/// An index whose next write fails, once.
struct FailsOnce {
    index: Rc<dyn ArtifactIndex>,
    failed: Cell<bool>,
}

#[async_trait(?Send)]
impl ArtifactIndex for FailsOnce {
    async fn load(&self) -> Result<IndexMap<String, Artifact>> {
        self.index.load().await
    }

    async fn record(&self, artifact: &Artifact) -> Result<()> {
        if !self.failed.replace(true) {
            return Err(OrreryError::plain("index write failed"));
        }
        self.index.record(artifact).await
    }

    async fn get(&self, id: &str) -> Result<Option<Artifact>> {
        self.index.get(id).await
    }

    async fn list(&self, query: &ArtifactQuery) -> Result<Vec<Artifact>> {
        self.index.list(query).await
    }
}

pub async fn a_blob_whose_metadata_write_failed_stays_invisible_is_inventoried_and_a_retry_adopts_it<B: Backend>() {
    let backend = B::create();
    if !offers::<B>(StoreCapability::ArtifactOrphanInventory) {
        assert!(backend.artifact_index().is_none());
        return;
    }
    // Make the index write fail after the blob is published, once. Every backend with an orphan
    // inventory commits a put through its index, whatever the index is.
    let index = Rc::new(FailsOnce {
        index: backend.artifact_index().unwrap(),
        failed: Cell::new(false),
    });
    let store = FileArtifactStore::with_index(backend.dir().unwrap(), index);
    let put = async |id: &str, body: &str| {
        let artifact = artifact(id, body.as_bytes());
        store.put(artifact, body.as_bytes().to_vec()).await
    };
    assert_eq!(
        put("art_lost", "orphan").await.unwrap_err().message(),
        "index write failed"
    );
    put("art_ok", "kept").await.unwrap();
    assert_eq!(store.get("art_lost").await.unwrap(), None);
    let listed = store.list(ArtifactQuery::default()).await.unwrap();
    assert_eq!(ids(&listed), ["art_ok"]);
    assert_eq!(store.unreferenced_blobs().await.unwrap(), [sha256_bytes(b"orphan")]);
    put("art_lost", "orphan").await.unwrap();
    assert_eq!(store.content("art_lost").await.unwrap(), "orphan");
    assert_eq!(store.unreferenced_blobs().await.unwrap(), Vec::<String>::new());
}
