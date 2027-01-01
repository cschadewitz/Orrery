//! The bytes of pictures and audio agents returned (#2536): kept once by hash, whole or not at all. From
//! packages/store/test/media-store-2536.test.ts. Its cases of listing, removing and collecting are of
//! functions that nothing but that file calls, and that are not here.

use std::rc::Rc;

use orrery_base::json;
use orrery_core::util::hash::sha256_bytes;
use orrery_js::json::to_value;
use orrery_model::OrreryEventInput;
use orrery_store::{FileMediaStore, InMemoryMediaStore, MediaStore, file_stores};
use pretty_assertions::assert_eq;

use crate::support::{TempDir, names_in, read, typed, write};

const PICTURE: &[u8] = &[0x89, 0x50, 0x4e, 0x47, 0x00, 0xff, 0xfe, 0x0a];
const OTHER: &[u8] = &[0xff, 0xd8, 0xff, 0x00];

fn hash() -> String {
    sha256_bytes(PICTURE)
}

async fn on_each(check: impl AsyncFn(&dyn MediaStore)) {
    let dir = TempDir::new();
    check(&FileMediaStore::new(dir.path())).await;
    check(&InMemoryMediaStore::default()).await;
}

#[tokio::test(flavor = "local")]
async fn gives_back_what_was_put_byte_for_byte_and_keeps_the_same_bytes_once() {
    on_each(async |media| {
        let (one, two, three) = tokio::join!(
            media.put(PICTURE.to_vec()),
            media.put(PICTURE.to_vec()),
            media.put(OTHER.to_vec())
        );
        assert_eq!(
            [one, two, three].map(Result::unwrap),
            [hash(), hash(), sha256_bytes(OTHER)]
        );
        assert_eq!(media.read(&hash()).await.unwrap().unwrap(), PICTURE);
        assert_eq!(media.read(&sha256_bytes(OTHER)).await.unwrap().unwrap(), OTHER);
        assert!(media.identity(&hash()).await.unwrap().is_some());
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn answers_nothing_for_a_hash_it_does_not_have_or_that_is_not_one() {
    on_each(async |media| {
        media.put(PICTURE.to_vec()).await.unwrap();
        for hash in [
            sha256_bytes(OTHER),
            String::new(),
            "../runs/run_a.jsonl".to_owned(),
            hash().to_uppercase(),
        ] {
            assert_eq!(media.read(&hash).await.unwrap(), None, "{hash}");
            assert_eq!(media.identity(&hash).await.unwrap(), None, "{hash}");
        }
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn keeps_the_same_bytes_in_one_file_and_leaves_no_lock_or_staging_file() {
    let dir = TempDir::new();
    let media = FileMediaStore::new(dir.path());
    let puts = (0..8).map(|n| media.put(if n % 2 == 0 { PICTURE } else { OTHER }.to_vec()));
    for put in futures_util::future::join_all(puts).await {
        put.unwrap();
    }
    let mut kept = [hash(), sha256_bytes(OTHER)];
    kept.sort();
    assert_eq!(names_in(&dir.join("media")), kept);
}

#[cfg(unix)]
#[tokio::test(flavor = "local")]
async fn is_private_to_its_owner() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = TempDir::new();
    FileMediaStore::new(dir.path()).put(PICTURE.to_vec()).await.unwrap();
    let mode = |path: String| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(dir.join("media")), 0o700);
    assert_eq!(mode(dir.join(&format!("media/{}", hash()))), 0o600);
}

#[tokio::test(flavor = "local")]
async fn leaves_another_writers_staging_file_alone_and_none_of_its_own() {
    let dir = TempDir::new();
    std::fs::create_dir(dir.join("media")).unwrap();
    let staging = format!(".{}.0b7c0d8e-0000-4000-8000-000000000000.tmp", hash());
    let inert = dir.join(&format!("media/{staging}"));
    write(&inert, "half a pic");
    let media = FileMediaStore::new(dir.path());
    media.put(PICTURE.to_vec()).await.unwrap();
    assert_eq!(media.read(&hash()).await.unwrap().unwrap(), PICTURE);
    assert_eq!(read(&inert), "half a pic");
    assert_eq!(names_in(&dir.join("media")), [staging, hash()]);
}

#[tokio::test(flavor = "local")]
async fn never_answers_damaged_bytes_and_mends_them_when_they_are_put_again() {
    let dir = TempDir::new();
    let media = FileMediaStore::new(dir.path());
    media.put(PICTURE.to_vec()).await.unwrap();
    write(&dir.join(&format!("media/{}", hash())), "not the picture");
    assert_eq!(media.read(&hash()).await.unwrap(), None);
    media.put(PICTURE.to_vec()).await.unwrap();
    assert_eq!(media.read(&hash()).await.unwrap().unwrap(), PICTURE);
}

#[tokio::test(flavor = "local")]
async fn marks_bytes_that_are_put_again_as_just_stored() {
    let dir = TempDir::new();
    let media = FileMediaStore::new(dir.path());
    media.put(PICTURE.to_vec()).await.unwrap();
    let file = dir.join(&format!("media/{}", hash()));
    let long_ago = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(86_400);
    let opened = std::fs::OpenOptions::new().write(true).open(&file).unwrap();
    opened.set_modified(long_ago).unwrap();
    drop(opened);
    media.put(PICTURE.to_vec()).await.unwrap();
    let age = std::fs::metadata(&file).unwrap().modified().unwrap().elapsed();
    assert!(age.unwrap_or_default().as_secs() < 60);
}

#[cfg(unix)]
#[tokio::test(flavor = "local")]
async fn does_not_write_through_a_link_put_in_a_hashs_place() {
    let dir = TempDir::new();
    let target = dir.join("someone-elses-file");
    write(&target, "keep me");
    std::fs::create_dir(dir.join("media")).unwrap();
    std::os::unix::fs::symlink(&target, dir.join(&format!("media/{}", hash()))).unwrap();
    let media = FileMediaStore::new(dir.path());
    assert_eq!(media.read(&hash()).await.unwrap(), None);
    media.put(PICTURE.to_vec()).await.unwrap();
    assert_eq!(read(&target), "keep me");
    assert_eq!(media.read(&hash()).await.unwrap().unwrap(), PICTURE);
}

#[tokio::test(flavor = "local")]
async fn removes_its_own_staging_file_when_it_cannot_publish() {
    let dir = TempDir::new();
    // A folder where the bytes belong: the rename over it fails.
    let folder = dir.join(&format!("media/{}", hash()));
    std::fs::create_dir_all(&folder).unwrap();
    write(&format!("{folder}/x"), "x");
    FileMediaStore::new(dir.path()).put(PICTURE.to_vec()).await.unwrap_err();
    assert_eq!(names_in(&dir.join("media")), [hash()]);
}

/// "a protected run's log keeps what names the media when a sensitive value happens to look like it".
#[tokio::test(flavor = "local")]
async fn a_protected_runs_log_keeps_what_names_the_media_when_a_secret_happens_to_look_like_it() {
    let dir = TempDir::new();
    let stores = Rc::new(file_stores(dir.path(), None, None).unwrap());
    let inputs = typed(json!({
        "runId": "run_secret",
        "workflowId": "w",
        "workflowVersion": "1",
        "vars": { "pin": PICTURE.len(), "word": "image" },
        "sensitiveNames": ["pin", "word"],
        "secrets": [PICTURE.len(), "image", "malformed", "a"],
    }));
    stores.execution.put_inputs(inputs).await.unwrap();
    let id = "med_01JF0000000000000000000000";
    let media = json!([{
        "id": id, "mediaType": "image/png", "size": PICTURE.len(), "contentHash": hash(), "name": "image of a cat.png",
    }]);
    let omitted = json!([{ "reason": "malformed", "detail": "Left out." }]);
    let event: OrreryEventInput = typed(json!({
        "type": "agent.update",
        "runId": "run_secret",
        "payload": {
            "stepRunId": "s1",
            "sessionId": "a1",
            "update": { "kind": "tool_call_update", "media": media, "mediaOmitted": omitted },
        },
    }));
    stores.events.append(event).await.unwrap();
    let events = stores.events.read("run_secret").await.unwrap();
    let logged = to_value(&events[0])["payload"]["update"].clone();
    let mut named = logged["media"][0].clone();
    let name = named.as_object_mut().unwrap().shift_remove("name").unwrap();
    assert!(!name.as_str().unwrap().contains("image"), "{name}");
    let kept = json!({ "id": id, "mediaType": "image/png", "size": PICTURE.len(), "contentHash": hash() });
    assert_eq!(named, kept);
    assert_eq!(logged["mediaOmitted"][0]["reason"], json!("malformed"));
}
