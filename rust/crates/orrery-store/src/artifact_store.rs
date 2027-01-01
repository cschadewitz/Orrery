//! `ArtifactStore`: content-addressed blob storage plus an index of artifact metadata. The engine
//! decides ids and versions; the store just persists.
//!
//! **A blob is bytes** (#226). There are two ways to read one back, because there are two kinds of
//! caller: `content(id)` decodes UTF-8 and returns a string, for the artifacts that are text (specs,
//! plans, diffs, reports), and `bytes(id)` returns the blob untouched, for a caller that knows it is
//! not text.
//! The index says which one is meaningful: `mediaType` is the producer's claim about the body and
//! `size` is how big it is.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{ErrorCode, Json, Logger, OrreryError, Result, finish, json, node_path};
use orrery_core::util::hash::sha256_bytes;
use orrery_js::json as js;
use orrery_model::{ARTIFACT_SCHEMA, Artifact};
use orrery_schema::Issue;
use orrery_sys::fs::{self, OpenFlags};
use orrery_sys::{NodeError, SysResult, SysResultExt as _};

use crate::body_identity::body_identity;
use crate::files::{READ_TO_SYNC, scratch_tag, sync_directories};
use crate::jsonl_log::JsonlLogDir;
use crate::schemas::parse;

/// A field that is `None` or empty matches everything.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArtifactQuery {
    pub run_id: Option<String>,
    pub kind: Option<String>,
    pub name: Option<String>,
}

impl ArtifactQuery {
    pub fn matches(&self, artifact: &Artifact) -> bool {
        let same = |wanted: &Option<String>, own: &str| {
            let wanted = wanted.as_deref().unwrap_or_default();
            wanted.is_empty() || wanted == own
        };
        same(&self.run_id, &artifact.produced_by.run_id)
            && same(&self.kind, &artifact.kind)
            && same(&self.name, &artifact.name)
    }
}

#[async_trait(?Send)]
pub trait ArtifactStore {
    /// `content` is the body's bytes. For a string that is its UTF-8, from
    /// [`orrery_js::string::to_utf8`].
    async fn put(&self, artifact: Artifact, content: Vec<u8>) -> Result<()>;
    async fn get(&self, id: &str) -> Result<Option<Artifact>>;
    /// The body decoded as UTF-8. Text callers want this; on a binary artifact it is mojibake,
    /// honestly.
    async fn content(&self, id: &str) -> Result<String>;
    /// The body exactly as it was put, byte for byte.
    async fn bytes(&self, id: &str) -> Result<Vec<u8>>;
    /// What tells the body the store holds for `artifact` now from any other, without reading it;
    /// `None` when it holds none. A caller that keeps what `bytes` gave it asks this before it
    /// uses that again (#2534): the index can still name a body that is gone.
    async fn body_identity(&self, artifact: &Artifact) -> Result<Option<String>>;
    async fn list(&self, query: ArtifactQuery) -> Result<Vec<Artifact>>;
}

fn details(artifact: &Artifact) -> Json {
    json!({
        "id": artifact.id,
        "name": &artifact.name,
        "version": artifact.version,
        "contentHash": artifact.content_hash,
    })
}

fn not_in_store(id: &str) -> OrreryError {
    OrreryError::new(ErrorCode::ArtifactMissing, format!("artifact {id} not in store"))
}

fn invalid_blob(artifact: &Artifact) -> OrreryError {
    OrreryError::new(
        ErrorCode::ArtifactInvalid,
        format!("artifact {} content does not match its SHA-256 hash", artifact.id),
    )
    .with_details(details(artifact))
}

fn verify_blob(artifact: &Artifact, bytes: &[u8]) -> Result<()> {
    if sha256_bytes(bytes) == artifact.content_hash {
        Ok(())
    } else {
        Err(invalid_blob(artifact))
    }
}

/// `/^[a-f0-9]{64}$/`
fn is_blob_name(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Every read of the index reads all of it, so one record that no reader accepts, such as a plugin's
/// artifact of kind "Test Report", would hide every artifact of every run.
fn refuse_unreadable(artifact: &Artifact) -> Result<()> {
    let Err(error) = ARTIFACT_SCHEMA.safe_parse(&js::to_value(artifact)) else {
        return Ok(());
    };
    let issue = |issue: &Issue| format!("{}: {}", issue.dotted(), issue.message);
    let issues: Vec<_> = error.issues.iter().map(issue).collect();
    let message = format!("artifact {} cannot be recorded: {}", artifact.id, issues.join("; "));
    let details = json!({ "id": artifact.id, "issues": issues });
    Err(OrreryError::new(ErrorCode::ArtifactInvalid, message).with_details(details))
}

/// Never interpret an invalid hash from an old or damaged index as a filesystem path.
fn blob_path(dir: &str, artifact: &Artifact) -> Result<String> {
    if !is_blob_name(&artifact.content_hash) {
        return Err(invalid_blob(artifact));
    }
    Ok(node_path::join(&[dir, &artifact.content_hash]))
}

/// Re-sync even an existing winner: an earlier publisher may have lost its acknowledgement.
async fn synchronize_blob(file: &str, artifact: &Artifact) -> Result<bool> {
    let Some(handle) = fs::open(file, READ_TO_SYNC).await.unless("ENOENT")? else {
        return Ok(false);
    };
    let verified = async {
        verify_blob(artifact, &handle.read_file().await?)?;
        Ok(handle.sync().await?)
    }
    .await;
    handle.close().await?;
    verified.map(|()| true)
}

/// Only a fully written, synced file can win the hash name; no publisher replaces it.
async fn publish_blob(dir: &str, artifact: &Artifact, bytes: Vec<u8>) -> Result<()> {
    let file = blob_path(dir, artifact)?;
    fs::mkdir_all(dir).await?;
    if !synchronize_blob(&file, artifact).await? {
        let name = format!(".{}.{}.tmp", artifact.content_hash, scratch_tag()?);
        let temporary = node_path::join(&[dir, &name]);
        let handle = fs::open(&temporary, OpenFlags::WX).await?;
        let written: SysResult<()> = async {
            handle.write_file(bytes).await?;
            handle.sync().await
        }
        .await;
        let closed = handle.close().await;
        let published: Result<()> = async {
            closed.and(written)?;
            match fs::link(&temporary, &file).await {
                Err(error) if error.is("EEXIST") => {
                    // Another publisher won. EEXIST alone does not establish valid/durable bytes.
                    if synchronize_blob(&file, artifact).await? {
                        Ok(())
                    } else {
                        Err(error.into())
                    }
                }
                linked => Ok(linked?),
            }
        }
        .await;
        // Only this publication's scratch file is disposable. Never repair/remove a blob.
        let _: Result<(), NodeError> = fs::unlink(&temporary).await;
        published?;
    }
    // Blob and newly created ancestor entries must be durable before publishing metadata.
    Ok(sync_directories(&node_path::resolve(&[dir])).await?)
}

/// Not hash-verified: test fixtures across the workspace put hand-written hashes through it. The
/// capability matrix says so (`artifact.verifiedContent: false`, #338).
#[derive(Clone, Default)]
pub struct InMemoryArtifactStore(Rc<RefCell<MemoryArtifacts>>);

#[derive(Default)]
struct MemoryArtifacts {
    index: IndexMap<String, Artifact>,
    blobs: HashMap<String, Vec<u8>>,
}

#[async_trait(?Send)]
impl ArtifactStore for InMemoryArtifactStore {
    async fn put(&self, artifact: Artifact, content: Vec<u8>) -> Result<()> {
        let mut held = self.0.borrow_mut();
        held.blobs.insert(artifact.content_hash.clone(), content);
        held.index.insert(artifact.id.clone(), artifact);
        Ok(())
    }

    async fn get(&self, id: &str) -> Result<Option<Artifact>> {
        Ok(self.0.borrow().index.get(id).cloned())
    }

    async fn content(&self, id: &str) -> Result<String> {
        Ok(orrery_js::buffer::to_utf8(&self.bytes(id).await?))
    }

    async fn bytes(&self, id: &str) -> Result<Vec<u8>> {
        let held = self.0.borrow();
        let artifact = held.index.get(id);
        let bytes = artifact.and_then(|artifact| held.blobs.get(&artifact.content_hash));
        bytes.cloned().ok_or_else(|| not_in_store(id))
    }

    async fn body_identity(&self, Artifact { content_hash, .. }: &Artifact) -> Result<Option<String>> {
        Ok(self
            .0
            .borrow()
            .blobs
            .contains_key(content_hash)
            .then(|| content_hash.clone()))
    }

    async fn list(&self, query: ArtifactQuery) -> Result<Vec<Artifact>> {
        let held = self.0.borrow();
        Ok(held.index.values().filter(|own| query.matches(own)).cloned().collect())
    }
}

/// Where a [`FileArtifactStore`] keeps what it knows of each artifact. A backend with its own index
/// gives one.
#[async_trait(?Send)]
pub trait ArtifactIndex {
    /// The whole index, by id, in first-written order. Makes the blobs' directory.
    async fn load(&self) -> Result<IndexMap<String, Artifact>>;
    /// Record `artifact` once its blob is durable; the commit point of a `put`.
    async fn record(&self, artifact: &Artifact) -> Result<()>;

    async fn get(&self, id: &str) -> Result<Option<Artifact>> {
        Ok(self.load().await?.shift_remove(id))
    }

    async fn list(&self, query: &ArtifactQuery) -> Result<Vec<Artifact>> {
        let mut index = self.load().await?;
        index.retain(|_, artifact| query.matches(artifact));
        Ok(index.into_values().collect())
    }
}

/// `<dir>/artifacts/index.jsonl`
pub struct FileArtifactIndex {
    blobs: String,
    log: JsonlLogDir,
}

impl FileArtifactIndex {
    pub fn new(dir: &str, logger: Option<Rc<dyn Logger>>) -> Self {
        FileArtifactIndex {
            blobs: FileArtifactStore::blobs_dir(dir),
            log: JsonlLogDir::logged(node_path::join(&[dir, "artifacts"]), logger),
        }
    }
}

#[async_trait(?Send)]
impl ArtifactIndex for FileArtifactIndex {
    async fn load(&self) -> Result<IndexMap<String, Artifact>> {
        fs::mkdir_all(&self.blobs).await?;
        let artifacts = self.log.read_committed("index", parse).await?;
        Ok(artifacts
            .into_iter()
            .map(|artifact: Artifact| (artifact.id.clone(), artifact))
            .collect())
    }

    async fn record(&self, artifact: &Artifact) -> Result<()> {
        self.log.append("index", |_| Ok(artifact.clone())).await?;
        Ok(())
    }
}

/// `<dir>/artifacts/blobs/<sha256>` + `<dir>/artifacts/index.jsonl`.
#[derive(Clone)]
pub struct FileArtifactStore {
    blobs: String,
    index: Rc<dyn ArtifactIndex>,
}

impl FileArtifactStore {
    pub fn new(dir: &str, logger: Option<Rc<dyn Logger>>) -> Self {
        Self::with_index(dir, Rc::new(FileArtifactIndex::new(dir, logger)))
    }

    /// The same blob files under another index.
    pub fn with_index(dir: &str, index: Rc<dyn ArtifactIndex>) -> Self {
        FileArtifactStore {
            blobs: Self::blobs_dir(dir),
            index,
        }
    }

    /// Where the store at `dir` keeps its blobs.
    pub fn blobs_dir(dir: &str) -> String {
        node_path::join(&[dir, "artifacts", "blobs"])
    }

    /// Blob hashes no index record references, sorted. `put` publishes the blob before it appends
    /// the index record, so a put whose index append failed leaves exactly such a blob: invisible to
    /// `get`, `list` and every reader, and adopted again by a retried `put` of the same content.
    /// This is the compensation inventory (#338): it only reports, and never deletes, because a
    /// concurrent `put` may be between its blob and its record. The answer is a projection of the
    /// index as it is now, not permission to reclaim: a reclaimer re-checks under its own fence, or
    /// after a grace period, before deleting. Scratch files from an interrupted publish are not
    /// blobs and are skipped.
    pub async fn unreferenced_blobs(&self) -> Result<Vec<String>> {
        let index = self.index.load().await?;
        let referenced: HashSet<_> = index.values().map(|artifact| artifact.content_hash.as_str()).collect();
        let mut names = fs::readdir(&self.blobs).await?;
        names.retain(|name| is_blob_name(name) && !referenced.contains(name.as_str()));
        names.sort();
        Ok(names)
    }
}

#[async_trait(?Send)]
impl ArtifactStore for FileArtifactStore {
    async fn put(&self, artifact: Artifact, content: Vec<u8>) -> Result<()> {
        let store = self.clone();
        finish(async move {
            refuse_unreadable(&artifact)?;
            verify_blob(&artifact, &content)?;
            publish_blob(&store.blobs, &artifact, content).await?;
            store.index.record(&artifact).await
        })
        .await
    }

    async fn get(&self, id: &str) -> Result<Option<Artifact>> {
        self.index.get(id).await
    }

    async fn content(&self, id: &str) -> Result<String> {
        Ok(orrery_js::buffer::to_utf8(&self.bytes(id).await?))
    }

    /// A blob is a file named by its hash, and it is read as bytes whichever view the caller wanted;
    /// decoding is `content`'s, so a file written before #226 (which was the same UTF-8 bytes under
    /// the same hash) reads back identically.
    async fn bytes(&self, id: &str) -> Result<Vec<u8>> {
        let artifact = self.get(id).await?.ok_or_else(|| not_in_store(id))?;
        let bytes = fs::read_file(blob_path(&self.blobs, &artifact)?)
            .await
            .map_err(|error| {
                if !error.is("ENOENT") {
                    return error.into();
                }
                OrreryError::new(ErrorCode::ArtifactMissing, format!("artifact {id} blob is missing"))
                    .with_details(details(&artifact))
                    .with_cause(error)
            })?;
        verify_blob(&artifact, &bytes)?;
        Ok(bytes)
    }

    async fn body_identity(&self, artifact: &Artifact) -> Result<Option<String>> {
        body_identity(&blob_path(&self.blobs, artifact)?).await
    }

    async fn list(&self, query: ArtifactQuery) -> Result<Vec<Artifact>> {
        self.index.list(&query).await
    }
}
