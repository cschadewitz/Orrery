//! A binary artifact round-trips (#226). Both stores are held to the same three promises: bytes
//! come back byte-exact, the hash over a text body is the hash it always was, and an index written
//! before any of this still loads.

use orrery_base::{ErrorCode, json};
use orrery_store::{Artifact, ArtifactQuery, ArtifactStore, FileArtifactStore, InMemoryArtifactStore};
use pretty_assertions::assert_eq;

use crate::support::{TempDir, artifact, artifact_with, assert_code, write};

/// A PNG signature, an IHDR-ish chunk, and a run of bytes no UTF-8 decoder can keep.
const PNG: [u8; 23] = [
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0xff, 0xfe, 0xc0,
    0x80, 0x00, 0x0a, 0x7f,
];

const TEXT: &str = "# Spec\n\nAn em dash — and a résumé, so this is not ASCII.\n";

async fn on_each(check: impl AsyncFn(&dyn ArtifactStore)) {
    let dir = TempDir::new();
    check(&InMemoryArtifactStore::default()).await;
    check(&FileArtifactStore::new(dir.path(), None)).await;
}

#[tokio::test(flavor = "local")]
async fn a_binary_body_round_trips_byte_for_byte() {
    on_each(async |store| {
        let png = artifact_with("art_png", &PNG, json!({ "mediaType": "image/png" }));
        store.put(png, PNG.to_vec()).await.unwrap();
        assert_eq!(store.bytes("art_png").await.unwrap(), PNG);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn a_text_body_is_unchanged_and_hashes_as_it_always_did() {
    on_each(async |store| {
        store
            .put(artifact("art_text", TEXT.as_bytes()), TEXT.into())
            .await
            .unwrap();
        assert_eq!(store.content("art_text").await.unwrap(), TEXT);
        assert_eq!(store.bytes("art_text").await.unwrap(), TEXT.as_bytes());
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn a_body_the_index_has_never_had_is_artifact_missing_either_way() {
    on_each(async |store| {
        for error in [
            assert_code(store.content("art_nope").await, ErrorCode::ArtifactMissing),
            assert_code(store.bytes("art_nope").await, ErrorCode::ArtifactMissing),
        ] {
            assert_eq!(error.message(), "artifact art_nope not in store");
        }
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn the_file_store_writes_the_blob_raw_so_a_png_on_disk_is_a_png() {
    let dir = TempDir::new();
    let png = artifact("art_png", &PNG);
    let blob = dir.join("artifacts/blobs") + "/" + png.content_hash();
    let store = FileArtifactStore::new(dir.path(), None);
    store.put(png, PNG.to_vec()).await.unwrap();
    assert_eq!(std::fs::read(blob).unwrap(), PNG);
}

/// The index is the compatibility surface, and #226 adds nothing to it: `mediaType` and `size`
/// already said what a body is and how big it is.
#[tokio::test(flavor = "local")]
async fn an_index_written_before_this_still_loads_and_its_bodies_still_read() {
    let dir = TempDir::new();
    // Exactly the row an older store appended: no field this change would have added, and a `size`
    // that is the old character count rather than the byte count.
    let size = TEXT.chars().count();
    let old = artifact_with(
        "art_old",
        TEXT.as_bytes(),
        json!({ "kind": "spec", "name": "spec", "size": size, "producedBy": { "runId": "run_old" } }),
    );
    std::fs::create_dir_all(dir.join("artifacts/blobs")).unwrap();
    write(&(dir.join("artifacts/blobs") + "/" + old.content_hash()), TEXT);
    write(
        &dir.join("artifacts/index.jsonl"),
        orrery_js::json::stringify(&old) + "\n",
    );
    let store = FileArtifactStore::new(dir.path(), None);
    assert_eq!(store.get("art_old").await.unwrap(), Some(old));
    assert_eq!(store.content("art_old").await.unwrap(), TEXT);
    assert_eq!(store.bytes("art_old").await.unwrap(), TEXT.as_bytes());
    let by = |query: ArtifactQuery| async {
        let found = store.list(query).await.unwrap();
        found.iter().map(Artifact::id).map(str::to_owned).collect::<Vec<_>>()
    };
    let run = |run: &str| ArtifactQuery {
        run_id: Some(run.to_owned()),
        ..ArtifactQuery::default()
    };
    let kind = |kind: &str| ArtifactQuery {
        kind: Some(kind.to_owned()),
        ..ArtifactQuery::default()
    };
    assert_eq!(by(run("run_old")).await, ["art_old"]);
    assert_eq!(by(kind("spec")).await, ["art_old"]);
    assert!(by(run("run_new")).await.is_empty());
    assert!(by(kind("plan")).await.is_empty());
    // An empty name asks for nothing in particular.
    assert_eq!(by(run("")).await, ["art_old"]);
}
