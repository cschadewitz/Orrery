//! Two small durable records the feedback dispatcher's daemon keeps (#2152; #1852, experimental flag
//! `feedback-triggers`):
//!
//! - **The lane fence counter.** One document (`dispatch`) holding the last fence a holding of the
//!   `feedback-dispatch` lease took. Each new holding takes the next one by compare-and-swap, under
//!   that lease (the caller's `with_ownership`), so fences only grow and a daemon that lost the lease
//!   writes no lane its successor wrote (`FeedbackLaneStore` refuses a lower fence).
//! - **The effect tag key.** 32 random bytes that tag Orrery's own comments (`tag_comment` in
//!   orrery-triggers), created once and kept: written and synced aside, then linked into place,
//!   which fails if another process published one first (its key is then read). A file of any other
//!   length is refused rather than replaced, since a changed key would stop Orrery recognising its
//!   own comments.

use orrery_base::{ErrorCode, Json, OrreryError, Result, finish, json};
use orrery_js::json as js;
use orrery_sys::durable_file::sync_directory;
use orrery_sys::fs::{self, OpenFlags};
use orrery_sys::{SysResultExt as _, crypto, path, process};

use crate::document_store::Document;
pub use crate::generated::feedback_dispatch::StoredFeedbackFence;
use crate::store_contracts::{ConditionalWriteResult, MAX_SAFE_INTEGER, VersionedDocumentStore};

impl Document for StoredFeedbackFence {
    fn id(&self) -> &str {
        StoredFeedbackFence::ID
    }
}

/// The lane fence counter's document.
pub fn stored_feedback_fence_schema(raw: Json) -> Result<StoredFeedbackFence> {
    let stored: StoredFeedbackFence = js::from_value(raw).map_err(OrreryError::foreign)?;
    if !(1..=MAX_SAFE_INTEGER).contains(&stored.fence) {
        return Err(OrreryError::plain("a fence is a positive whole number"));
    }
    Ok(stored)
}

/// Take the next lane fence: one more than the last taken. Call under the dispatch lease. A
/// counter another writer moved in between is `REVISION_STALE`, and nothing is taken.
pub async fn next_feedback_fence(store: &dyn VersionedDocumentStore<StoredFeedbackFence>) -> Result<i64> {
    let current = store.get_versioned(StoredFeedbackFence::ID).await?;
    let fence = current.as_ref().map_or(0, |current| current.doc.fence) + 1;
    let version = current.as_ref().map(|current| current.version.as_str());
    match store.put_if_version(StoredFeedbackFence { fence }, version).await? {
        ConditionalWriteResult::Written(_) => Ok(fence),
        ConditionalWriteResult::Conflict { .. } => Err(OrreryError::new(
            ErrorCode::RevisionStale,
            "the feedback lane fence moved while it was taken",
        )
        .with_details(json!({ "reason": "moved" }))),
    }
}

pub const FEEDBACK_EFFECT_KEY_FILE: &str = "feedback-effect-key";
const KEY_BYTES: usize = 32;

/// The effect tag key in `dir` (the daemon's auth directory), created on first use.
pub async fn feedback_effect_key(dir: &str) -> Result<[u8; KEY_BYTES]> {
    let file = path::join(&[dir, FEEDBACK_EFFECT_KEY_FILE]);
    if let Some(key) = fs::read_file(&file).await.unless("ENOENT")? {
        return key_of(key);
    }
    let dir = dir.to_owned();
    finish(async move {
        fs::mkdir_all_mode(&dir, 0o700).await?;
        let suffix = hex::encode(crypto::random_bytes::<6>());
        let name = format!(".{FEEDBACK_EFFECT_KEY_FILE}.{}.{suffix}", process::pid());
        let aside = path::join(&[&dir, &name]);
        let published = publish(&dir, &aside, &file).await;
        // Left behind, it is only a key nobody uses.
        let _ = fs::unlink(&aside).await;
        published?;
        key_of(fs::read_file(&file).await?)
    })
    .await
}

fn key_of(bytes: Vec<u8>) -> Result<[u8; KEY_BYTES]> {
    bytes.try_into().map_err(|_| {
        OrreryError::new(
            ErrorCode::ConfigInvalid,
            format!("{FEEDBACK_EFFECT_KEY_FILE} is not a {KEY_BYTES}-byte key"),
        )
    })
}

async fn publish(dir: &str, aside: &str, file: &str) -> Result<()> {
    let handle = fs::open_mode(aside, OpenFlags::WX, 0o600).await?;
    let written = async {
        handle.write_file(crypto::random_bytes::<KEY_BYTES>()).await?;
        handle.sync().await
    }
    .await;
    handle.close().await?;
    written?;
    fs::link(aside, file).await.unless("EEXIST")?;
    Ok(sync_directory(dir).await?)
}
