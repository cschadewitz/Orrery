//! `MediaStore`: the bytes of the pictures and recordings agents returned (#2536), by their SHA-256, in
//! `<store>/media/`. The same bytes are kept once, whichever runs returned them. What they are and whose
//! they are is in the event logs that name them (`AgentMedia` on `agent.update`), and only there: this
//! store answers a hash, so a caller must first find the hash in a log it may read.
//!
//! `put` ends once the bytes are durable, so an event appended after it never names bytes that a crash
//! lost. A crash between the two leaves bytes no log names, which TypeScript's `collectUnnamedMedia` can
//! remove; nothing calls that yet. The lock per hash is between those two: a `put` of bytes the collector is
//! about to remove either finds them gone and writes them again, or marks them as just stored and they stay.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock as _, Result, SystemClock, finish, node_path};
use orrery_core::util::hash::sha256_bytes;
use orrery_sys::crypto::random_uuid;
use orrery_sys::durable_file::{replace_file, sync_directory};
use orrery_sys::file_lock::{FileLockOptions, HeldLock, with_file_lock};
use orrery_sys::fs::{self, OpenFlags};
use orrery_sys::{SysResult, SysResultExt as _};

use crate::body_identity::body_identity;

#[async_trait(?Send)]
pub trait MediaStore {
    /// Keep `bytes` durably and return their hash. Bytes already kept are not written again.
    async fn put(&self, bytes: Vec<u8>) -> Result<String>;
    /// The bytes with this hash, checked against it; `None` when they are missing or damaged.
    async fn read(&self, content_hash: &str) -> Result<Option<Vec<u8>>>;
    /// What tells the file that holds these bytes now from any other, without reading it ([`body_identity`]).
    async fn identity(&self, content_hash: &str) -> Result<Option<String>>;
}

/// The folder in a store that holds the bytes.
const MEDIA_DIR: &str = "media";
/// A step waits for its picture to be stored, so not for the default minute.
const LOCK_TIMEOUT_MS: i64 = 10_000;

/// `/^[a-f0-9]{64}$/`. Never use anything else from a log as a path.
fn is_hash(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// The files of a store in `<store>/media/`.
#[derive(Clone)]
pub struct FileMediaStore {
    dir: Rc<str>,
}

impl FileMediaStore {
    pub fn new(store_dir: &str) -> Self {
        FileMediaStore {
            dir: node_path::join(&[store_dir, MEDIA_DIR]).into(),
        }
    }

    fn file(&self, content_hash: &str) -> String {
        node_path::join(&[&self.dir, content_hash])
    }

    async fn keep(self, bytes: Vec<u8>) -> Result<String> {
        let content_hash = sha256_bytes(&bytes);
        fs::mkdir_all_mode(&*self.dir, 0o700).await?;
        let lock = self.file(&format!("{content_hash}.lock"));
        let options = FileLockOptions {
            timeout_ms: Some(LOCK_TIMEOUT_MS),
            ..FileLockOptions::default()
        };
        with_file_lock(lock, &options, async |held: &HeldLock| {
            if !self.renew(&content_hash).await? {
                self.publish(&content_hash, bytes, held).await?;
            }
            // Also for bytes that were there: whoever wrote them may have crashed before this.
            sync_directory(&*self.dir).await?;
            Ok(sync_directory(node_path::dirname(&self.dir)).await?)
        })
        .await?;
        Ok(content_hash)
    }

    /// Mark bytes that are already here, whole, as just stored; false when they are not.
    async fn renew(&self, content_hash: &str) -> SysResult<bool> {
        let Some(handle) = fs::open(self.file(content_hash), OpenFlags::R_PLUS)
            .await
            .unless("ENOENT")?
        else {
            return Ok(false);
        };
        let renewed = async {
            if sha256_bytes(&handle.read_file().await?) != content_hash {
                return Ok(false);
            }
            let now = SystemClock.now() as f64 / 1000.0;
            handle.utimes(now, now).await?;
            handle.sync().await?;
            Ok(true)
        }
        .await;
        handle.close().await?;
        renewed
    }

    /// Only whole, synced bytes get the hash's name. This replaces a damaged file of that name.
    async fn publish(&self, content_hash: &str, bytes: Vec<u8>, held: &HeldLock) -> Result<()> {
        let staged = self.file(&format!(".{content_hash}.{}.tmp", random_uuid()));
        let handle = fs::open_mode(&staged, OpenFlags::WX, 0o600).await?;
        let published: Result<()> = async {
            let written: SysResult<()> = async {
                handle.write_file(bytes).await?;
                handle.sync().await
            }
            .await;
            handle.close().await?;
            written?;
            held.still_held().await?;
            Ok(replace_file(&staged, self.file(content_hash)).await?)
        }
        .await;
        if published.is_err() {
            // Only the staging file made here; another's may still be in use.
            let _ = fs::unlink(&staged).await;
        }
        published
    }
}

#[async_trait(?Send)]
impl MediaStore for FileMediaStore {
    async fn put(&self, bytes: Vec<u8>) -> Result<String> {
        finish(self.clone().keep(bytes)).await
    }

    async fn read(&self, content_hash: &str) -> Result<Option<Vec<u8>>> {
        if !is_hash(content_hash) {
            return Ok(None);
        }
        let bytes = fs::read_file(self.file(content_hash)).await.unless("ENOENT")?;
        Ok(bytes.filter(|bytes| sha256_bytes(bytes) == content_hash))
    }

    async fn identity(&self, content_hash: &str) -> Result<Option<String>> {
        if !is_hash(content_hash) {
            return Ok(None);
        }
        body_identity(&self.file(content_hash)).await
    }
}

#[derive(Default)]
pub struct InMemoryMediaStore {
    kept: RefCell<HashMap<String, Vec<u8>>>,
}

#[async_trait(?Send)]
impl MediaStore for InMemoryMediaStore {
    async fn put(&self, bytes: Vec<u8>) -> Result<String> {
        let content_hash = sha256_bytes(&bytes);
        self.kept.borrow_mut().entry(content_hash.clone()).or_insert(bytes);
        Ok(content_hash)
    }

    async fn read(&self, content_hash: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.kept.borrow().get(content_hash).cloned())
    }

    async fn identity(&self, content_hash: &str) -> Result<Option<String>> {
        let kept = self.kept.borrow().contains_key(content_hash);
        Ok(kept.then(|| content_hash.to_owned()))
    }
}
