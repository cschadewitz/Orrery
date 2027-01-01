//! Small keyed document collections, and [`Stores`], the bundle the daemon runs on.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{Clock, ErrorCode, Logger, OrreryError, Promise, Result, json, node_path, system_clock};
use orrery_js::json as js;
use orrery_model::{Decision, Dependency, Plan, Request, Risk, WorkItem};
use orrery_sys::SysResultExt as _;
use orrery_sys::fs::{self, OpenFlags};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::sync::oneshot;

use crate::artifact_store::{ArtifactStore, FileArtifactStore, InMemoryArtifactStore};
use crate::claim_store::{ClaimStore, FileClaimStore, InMemoryClaimStore};
use crate::event_store::{EventStore, InMemoryEventStore};
use crate::execution_store::{ExecutionStore, FileExecutionStore, InMemoryExecutionStore};
use crate::files::{Fingerprint, scratch_name};
use crate::jsonl_event_store::JsonlEventStore;
use crate::jsonl_log::Parser;
use crate::lease_store::{FileLeaseStore, InMemoryLeaseStore, LeaseStore};
use crate::mailbox_store::{InMemoryMailboxJournal, JsonlMailboxJournal, MailboxJournal};
use crate::media_store::{FileMediaStore, InMemoryMediaStore, MediaStore};
use crate::memory_store::{InMemoryMemoryJournal, JsonlMemoryJournal, MemoryJournal};
use crate::plan_store::{PlanStores, file_plan_stores, memory_plan_stores};
use crate::protected_event_store::ProtectedEventStore;
use crate::schemas::parse;
use crate::store_backend::{StoreBackend, refuse_other_backend};
use crate::store_contracts::{
    ConditionalWriteResult, DocumentPage, DocumentQuery, DocumentVersion, FILE_STORE_CAPABILITIES,
    MEMORY_STORE_CAPABILITIES, StoreCapabilityMatrix, UnitOfWork, VersionedDocument, VersionedDocumentStore,
    document_version, page_documents,
};
use crate::tool_telemetry_store::{InMemoryToolTelemetryStore, ToolTelemetryStore, file_tool_telemetry_store};
use crate::workflow_store::{FileWorkflowVersionStore, InMemoryWorkflowVersionStore, WorkflowVersionStore};
use orrery_sys::durable_file::replace_file;
use orrery_sys::file_lock::{FileLockOptions, HeldLock, with_file_lock};

/// Something a collection holds: `T extends { id: string }`.
pub trait Document: Clone + Serialize + DeserializeOwned + 'static {
    fn id(&self) -> &str;
}

macro_rules! documents {
    ($($name:ident)*) => {
        $(
            impl Document for $name {
                fn id(&self) -> &str {
                    &self.id
                }
            }
        )*
    };
}

documents! { Decision Dependency Plan Request Risk WorkItem }

/// Every document that goes in or comes out is the caller's own copy (#338): changing one never
/// changes what is stored without a write.
#[async_trait(?Send)]
pub trait DocumentStore<T: Document> {
    /// This collection with versions, compare-and-swap and queries, when the backend has them.
    fn versioned(&self) -> Option<Rc<dyn VersionedDocumentStore<T>>> {
        None
    }

    async fn get(&self, id: &str) -> Result<Option<T>>;
    async fn put(&self, doc: T) -> Result<()>;
    /// Write several documents as one unit; cheaper than a `put` per doc on file-backed stores.
    async fn put_many(&self, docs: Vec<T>) -> Result<()>;
    async fn delete(&self, id: &str) -> Result<()>;
    /// Every document. `list(predicate)` is this and a filter.
    async fn list(&self) -> Result<Vec<T>>;
}

/// The in-process reference collection. No method waits between its read and its write, so a
/// conditional write cannot interleave with another one.
pub struct InMemoryDocumentStore<T>(Rc<RefCell<IndexMap<String, T>>>);

impl<T> Clone for InMemoryDocumentStore<T> {
    fn clone(&self) -> Self {
        InMemoryDocumentStore(self.0.clone())
    }
}

impl<T> Default for InMemoryDocumentStore<T> {
    fn default() -> Self {
        InMemoryDocumentStore(Rc::default())
    }
}

impl<T: Document> InMemoryDocumentStore<T> {
    pub fn new() -> Self {
        Self::default()
    }

    /// The conflict a write that expects `expected` runs into, if it does.
    fn conflict(&self, id: &str, expected: Option<&str>) -> Option<ConditionalWriteResult<T>> {
        let docs = self.0.borrow();
        let current = docs.get(id).map(|doc| VersionedDocument {
            doc: doc.clone(),
            version: document_version(doc),
        });
        let version = current.as_ref().map(|current| current.version.as_str());
        (version != expected).then_some(ConditionalWriteResult::Conflict { current })
    }
}

#[async_trait(?Send)]
impl<T: Document> DocumentStore<T> for InMemoryDocumentStore<T> {
    fn versioned(&self) -> Option<Rc<dyn VersionedDocumentStore<T>>> {
        Some(Rc::new(self.clone()))
    }

    async fn get(&self, id: &str) -> Result<Option<T>> {
        Ok(self.0.borrow().get(id).cloned())
    }

    async fn put(&self, doc: T) -> Result<()> {
        self.0.borrow_mut().insert(doc.id().to_owned(), doc);
        Ok(())
    }

    async fn put_many(&self, docs: Vec<T>) -> Result<()> {
        let mut held = self.0.borrow_mut();
        held.extend(docs.into_iter().map(|doc| (doc.id().to_owned(), doc)));
        Ok(())
    }

    async fn delete(&self, id: &str) -> Result<()> {
        self.0.borrow_mut().shift_remove(id);
        Ok(())
    }

    async fn list(&self) -> Result<Vec<T>> {
        Ok(self.0.borrow().values().cloned().collect())
    }
}

#[async_trait(?Send)]
impl<T: Document> VersionedDocumentStore<T> for InMemoryDocumentStore<T> {
    async fn get_versioned(&self, id: &str) -> Result<Option<VersionedDocument<T>>> {
        Ok(self.0.borrow().get(id).map(|doc| VersionedDocument {
            doc: doc.clone(),
            version: document_version(doc),
        }))
    }

    async fn put_if_version(&self, doc: T, expected: Option<&str>) -> Result<ConditionalWriteResult<T>> {
        if let Some(conflict) = self.conflict(doc.id(), expected) {
            return Ok(conflict);
        }
        let version = document_version(&doc);
        self.0.borrow_mut().insert(doc.id().to_owned(), doc);
        Ok(ConditionalWriteResult::Written(Some(version)))
    }

    async fn delete_if_version(&self, id: &str, expected: &str) -> Result<ConditionalWriteResult<T>> {
        if let Some(conflict) = self.conflict(id, Some(expected)) {
            return Ok(conflict);
        }
        self.0.borrow_mut().shift_remove(id);
        Ok(ConditionalWriteResult::Written(None))
    }

    async fn query(&self, query: DocumentQuery) -> Result<DocumentPage<T>> {
        page_documents(self.list().await?, &query)
    }
}

/// A mutation waiting to be applied to the file, kept until a locked write has carried it. A
/// conditional one is decided inside the lock against the file as it is then.
enum Mutation<T> {
    Put(Vec<Rc<T>>),
    Delete(String),
    PutIf(Rc<T>, Option<DocumentVersion>),
    DeleteIf(String, DocumentVersion),
}

impl<T> Mutation<T> {
    fn is_conditional(&self) -> bool {
        matches!(self, Mutation::PutIf(..) | Mutation::DeleteIf(..))
    }
}

/// What a conditional mutation came to; `None` for any other.
type Outcome<T> = Option<ConditionalWriteResult<T>>;

struct Queued<T> {
    mutation: Rc<Mutation<T>>,
    /// Wakes the caller once the write carrying this mutation has committed or failed.
    settle: oneshot::Sender<Result<Outcome<T>>>,
}

type Collection<T> = IndexMap<String, Rc<T>>;

/// How far a write got before it failed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Prepare,
    Rename,
    Committed,
}

struct Cached<T> {
    collection: Rc<Collection<T>>,
    /// What the collection was read from; the cache is trusted only while this still holds. `None`
    /// is a missing file.
    fingerprint: Option<Fingerprint>,
}

struct JsonFile<T> {
    file: String,
    parse: Parser<T>,
    cache: RefCell<Option<Cached<T>>>,
    /// Mutations not yet carried by a completed write, in the order they were made.
    queue: RefCell<VecDeque<Queued<T>>>,
    /// One write at a time.
    writing: tokio::sync::Mutex<()>,
    /// A write that has not started yet, and so will still pick up further mutations.
    pending: Cell<bool>,
}

/// Whole-collection JSON file, written atomically (tmp + rename), safe for two processes over one
/// file (#196).
///
/// The collection is cached, but the cache is trusted only while `stat` reports the same inode,
/// size and modification time as it was read from, the idiom
/// [`JsonlLogDir`](crate::JsonlLogDir) uses for a log tail. Every read re-validates, so another
/// process's write is picked up rather than papered over, and a missing file is an empty
/// collection.
///
/// A whole-file rewrite is a read-modify-write, so it is only correct under a lock: every mutation
/// runs inside [`with_file_lock`] on `<file>.lock`, re-reads the file when it changed underneath,
/// applies itself to that fresh map and renames the result into place. What is cached between locks
/// is therefore never the basis of a write.
///
/// Mutations are queued rather than applied to the cache, and everything queued while a locked
/// write is in flight is coalesced into the next one, so N concurrent puts cost at most two writes
/// rather than N. Reads see the cache with the queue applied on top, and each call still resolves
/// only once its own change has hit disk.
///
/// Compare-and-swap (#338) rides the same queue: a conditional mutation is checked inside the lock,
/// against the freshly re-read file and the batch's earlier mutations, so of two state-changing
/// writers holding one version only the first can win, in this process or another. A conditional
/// mutation always *ends* its batch: what it was decided against is exactly what that write
/// commits, so a success's version and a conflict's `current` both describe committed state, never
/// an intermediate one a later mutation in the same write overwrote. Mutations after it go into the
/// next write. A document's version is the hash of its parsed content, computed on read, so nothing
/// new is written to the file.
///
/// `get`, `list` and `query` keep their read-your-writes view (the file plus this process's queued
/// unconditional mutations); `get_versioned` reads only the committed file, because a version is
/// what a caller will compare against on disk. A conditional mutation is never shown before it has
/// been decided and written.
pub struct JsonFileDocumentStore<T>(Rc<JsonFile<T>>);

impl<T> Clone for JsonFileDocumentStore<T> {
    fn clone(&self) -> Self {
        JsonFileDocumentStore(self.0.clone())
    }
}

impl<T: Document> JsonFileDocumentStore<T> {
    pub fn new(file: impl Into<String>, parse: Parser<T>) -> Self {
        JsonFileDocumentStore(Rc::new(JsonFile {
            file: file.into(),
            parse,
            cache: RefCell::new(None),
            queue: RefCell::default(),
            writing: tokio::sync::Mutex::default(),
            pending: Cell::new(false),
        }))
    }

    /// Queue `mutation` and wait for the write that carries it. Callers that mutate before a
    /// scheduled write starts join it; later ones get the next one, which re-reads the file again
    /// before it applies them. The write goes on if the caller stops waiting.
    async fn commit(&self, mutation: Mutation<T>) -> Result<Outcome<T>> {
        let (settle, settled) = oneshot::channel();
        let mutation = Rc::new(mutation);
        self.0.queue.borrow_mut().push_back(Queued { mutation, settle });
        if !self.0.pending.replace(true) {
            let collection = self.0.clone();
            drop(Promise::spawn(async move { collection.write_queued().await }));
        }
        match settled.await {
            Ok(outcome) => outcome,
            // Only a runtime that is shutting down drops a write.
            Err(_) => std::future::pending().await,
        }
    }

    async fn commit_conditional(&self, mutation: Mutation<T>) -> Result<ConditionalWriteResult<T>> {
        let outcome = self.commit(mutation).await?;
        outcome.ok_or_else(|| OrreryError::plain("a conditional write was not decided"))
    }
}

impl<T: Document> JsonFile<T> {
    /// The file's identity right now, or `None` when it does not exist.
    async fn fingerprint(&self) -> Result<Option<Fingerprint>> {
        let now = fs::stat(&self.file).await.unless("ENOENT")?;
        Ok(now.map(|now| Fingerprint {
            changed: 0,
            ..Fingerprint::from(&now)
        }))
    }

    /// The collection as it is on disk: from the cache while the file is unchanged, otherwise
    /// re-read. The fingerprint is taken *before* the read, so a write that lands in between only
    /// costs a later re-read and never caches stale contents under a current identity.
    async fn load(&self) -> Result<Rc<Collection<T>>> {
        let fingerprint = self.fingerprint().await?;
        if let Some(cached) = &*self.cache.borrow()
            && cached.fingerprint == fingerprint
        {
            return Ok(cached.collection.clone());
        }
        let mut collection = Collection::new();
        if fingerprint.is_some()
            && let Some(text) = fs::read_text(&self.file).await.unless("ENOENT")?
        {
            let raw = js::parse(&text).map_err(OrreryError::foreign)?;
            let orrery_base::Json::Array(docs) = raw else {
                return Err(OrreryError::plain("raw is not iterable"));
            };
            for raw in docs {
                let doc = (self.parse)(raw)?;
                collection.insert(doc.id().to_owned(), Rc::new(doc));
            }
        }
        let collection = Rc::new(collection);
        *self.cache.borrow_mut() = Some(Cached {
            collection: collection.clone(),
            fingerprint,
        });
        Ok(collection)
    }

    /// What a reader should see: the file plus this process's not-yet-written mutations.
    async fn view(&self) -> Result<Rc<Collection<T>>> {
        let mut view = self.load().await?;
        let queue = self.queue.borrow();
        for queued in queue.iter().filter(|queued| !queued.mutation.is_conditional()) {
            self.apply(Rc::make_mut(&mut view), &queued.mutation)?;
        }
        Ok(view)
    }

    /// The version a reader of the file would compute: the document as it parses back from JSON,
    /// so a write and the read after it agree even when the schema fills defaults or drops absent
    /// fields.
    fn version_of(&self, doc: &T) -> Result<DocumentVersion> {
        Ok(document_version(&(self.parse)(js::to_value(doc))?))
    }

    fn versioned(&self, collection: &Collection<T>, id: &str) -> Result<Option<VersionedDocument<T>>> {
        let Some(doc) = collection.get(id) else { return Ok(None) };
        Ok(Some(VersionedDocument {
            doc: T::clone(doc),
            version: self.version_of(doc)?,
        }))
    }

    /// Apply one mutation. A conditional one whose expectation does not hold is a conflict and
    /// changes nothing.
    fn apply(&self, collection: &mut Collection<T>, mutation: &Mutation<T>) -> Result<Outcome<T>> {
        let conflict = |collection: &Collection<T>, id: &str, expected: Option<&str>| -> Result<Outcome<T>> {
            let current = self.versioned(collection, id)?;
            let version = current.as_ref().map(|current| current.version.as_str());
            Ok((version != expected).then_some(ConditionalWriteResult::Conflict { current }))
        };
        match mutation {
            Mutation::Put(docs) => {
                collection.extend(docs.iter().map(|doc| (doc.id().to_owned(), doc.clone())));
                Ok(None)
            }
            Mutation::Delete(id) => {
                collection.shift_remove(id);
                Ok(None)
            }
            Mutation::PutIf(doc, expected) => {
                if let Some(conflict) = conflict(collection, doc.id(), expected.as_deref())? {
                    return Ok(Some(conflict));
                }
                let version = self.version_of(doc)?;
                collection.insert(doc.id().to_owned(), doc.clone());
                Ok(Some(ConditionalWriteResult::Written(Some(version))))
            }
            Mutation::DeleteIf(id, expected) => {
                if let Some(conflict) = conflict(collection, id, Some(expected))? {
                    return Ok(Some(conflict));
                }
                collection.shift_remove(id);
                Ok(Some(ConditionalWriteResult::Written(None)))
            }
        }
    }

    /// Write everything queued so far, in as few batches as conditional boundaries allow: each batch
    /// ends at the first conditional mutation (inclusive), so a conditional's outcome is the state
    /// its own write commits.
    async fn write_queued(&self) {
        let _turn = self.writing.lock().await;
        // Cleared before counting the queue, so mutations made from here on schedule a fresh write
        // rather than silently missing this one.
        self.pending.set(false);
        let mut remaining = self.queue.borrow().len();
        while remaining > 0 {
            let batch: Vec<_> = {
                let queue = self.queue.borrow();
                let conditional = queue
                    .iter()
                    .take(remaining)
                    .position(|queued| queued.mutation.is_conditional());
                let size = conditional.map_or(remaining, |at| at + 1);
                queue.iter().take(size).map(|queued| queued.mutation.clone()).collect()
            };
            // Only this batch fails; later batches are still attempted, and each caller learns its
            // own mutation's fate.
            let mut written = self.write(&batch).await;
            // Retire this batch even when setup or lock acquisition failed, so a rejected mutation
            // never reappears in a later write. Only appends happen meanwhile, so the head is still
            // this batch.
            let retired: Vec<_> = self.queue.borrow_mut().drain(..batch.len()).collect();
            remaining -= retired.len();
            // Each caller resumes as soon as its own batch is decided, before any later batch can
            // commit over it.
            for queued in retired {
                let outcome = match &mut written {
                    Ok(decided) if queued.mutation.is_conditional() => Ok(decided.take()),
                    Ok(_) => Ok(None),
                    Err(error) => Err(error.clone()),
                };
                // A caller that stopped waiting does not want to know.
                let _ = queued.settle.send(outcome);
            }
            tokio::task::yield_now().await;
        }
    }

    /// One locked read-modify-write of the whole collection carrying `batch`. The rename is the
    /// commit point, and the outcome a caller sees follows it (#338):
    ///
    /// - a failure *before* the rename fails with the underlying error: nothing was committed, so
    ///   retrying is safe;
    /// - a failure *of* the rename fails with `STORE_WRITE` and `details.outcome: "uncertain"`: the
    ///   new file may or may not be in place, so the caller must re-read before retrying;
    /// - a failure *after* the rename (refreshing the cache fingerprint, releasing the lock) is not
    ///   one: the batch is committed and its results stand. The cache is dropped so the next read
    ///   goes to disk; a lock that could not be released surfaces on the next write.
    async fn write(&self, batch: &[Rc<Mutation<T>>]) -> Result<Outcome<T>> {
        let stage = Cell::new(Stage::Prepare);
        let mut decided = None;
        let result = self.write_locked(batch, &stage, &mut decided).await;
        let Err(error) = result else { return Ok(decided) };
        if stage.get() == Stage::Prepare {
            return Err(error);
        }
        *self.cache.borrow_mut() = None;
        if stage.get() == Stage::Committed {
            return Ok(decided);
        }
        Err(OrreryError::new(
            ErrorCode::StoreWrite,
            format!(
                "the outcome of a write to {} is unknown: re-read before retrying",
                self.file
            ),
        )
        .with_details(json!({ "file": self.file, "outcome": "uncertain" }))
        .with_cause(error))
    }

    async fn write_locked(
        &self,
        batch: &[Rc<Mutation<T>>],
        stage: &Cell<Stage>,
        decided: &mut Outcome<T>,
    ) -> Result<()> {
        fs::mkdir_all(node_path::dirname(&self.file)).await?;
        let lock = format!("{}.lock", self.file);
        with_file_lock(&lock, &FileLockOptions::default(), async |_: &HeldLock| {
            // Inside the lock, so nothing can write between this read and the rename.
            let mut collection = Collection::clone(&*self.load().await?);
            let mut changed = false;
            for mutation in batch {
                let outcome = self.apply(&mut collection, mutation)?;
                changed |= outcome.as_ref().is_none_or(ConditionalWriteResult::ok);
                *decided = outcome;
            }
            // Every mutation was a conditional write that lost: the file is already right.
            if !changed {
                return Ok(());
            }
            let body = js::stringify_indent(&collection.values().map(|doc| &**doc).collect::<Vec<_>>(), 2);
            let scratch = scratch_name(&self.file)?;
            // Flushed before the rename: the rename is what makes the new file visible, and a
            // machine that loses power between the two would otherwise publish a name pointing at
            // bytes that never reached the disk.
            let handle = fs::open(&scratch, OpenFlags::W).await?;
            let written = async {
                handle.write_file(body).await?;
                handle.sync().await
            }
            .await;
            handle.close().await?;
            written?;
            stage.set(Stage::Rename);
            replace_file(&scratch, &self.file).await?;
            stage.set(Stage::Committed);
            let fingerprint = self.fingerprint().await?;
            *self.cache.borrow_mut() = Some(Cached {
                collection: Rc::new(collection),
                fingerprint,
            });
            Ok(())
        })
        .await
    }
}

fn copies<T: Document>(collection: &Collection<T>) -> Vec<T> {
    collection.values().map(|doc| T::clone(doc)).collect()
}

#[async_trait(?Send)]
impl<T: Document> DocumentStore<T> for JsonFileDocumentStore<T> {
    fn versioned(&self) -> Option<Rc<dyn VersionedDocumentStore<T>>> {
        Some(Rc::new(self.clone()))
    }

    async fn get(&self, id: &str) -> Result<Option<T>> {
        Ok(self.0.view().await?.get(id).map(|doc| T::clone(doc)))
    }

    async fn put(&self, doc: T) -> Result<()> {
        self.put_many(vec![doc]).await
    }

    async fn put_many(&self, docs: Vec<T>) -> Result<()> {
        if docs.is_empty() {
            return Ok(());
        }
        let docs = docs.into_iter().map(Rc::new).collect();
        self.commit(Mutation::Put(docs)).await?;
        Ok(())
    }

    async fn delete(&self, id: &str) -> Result<()> {
        self.commit(Mutation::Delete(id.to_owned())).await?;
        Ok(())
    }

    async fn list(&self) -> Result<Vec<T>> {
        Ok(copies(&*self.0.view().await?))
    }
}

#[async_trait(?Send)]
impl<T: Document> VersionedDocumentStore<T> for JsonFileDocumentStore<T> {
    async fn get_versioned(&self, id: &str) -> Result<Option<VersionedDocument<T>>> {
        let collection = self.0.load().await?;
        self.0.versioned(&collection, id)
    }

    async fn put_if_version(&self, doc: T, expected: Option<&str>) -> Result<ConditionalWriteResult<T>> {
        let expected = expected.map(str::to_owned);
        self.commit_conditional(Mutation::PutIf(Rc::new(doc), expected)).await
    }

    async fn delete_if_version(&self, id: &str, expected: &str) -> Result<ConditionalWriteResult<T>> {
        let mutation = Mutation::DeleteIf(id.to_owned(), expected.to_owned());
        self.commit_conditional(mutation).await
    }

    async fn query(&self, query: DocumentQuery) -> Result<DocumentPage<T>> {
        page_documents(copies(&*self.0.view().await?), &query)
    }
}

#[derive(Clone)]
pub struct Stores {
    pub events: Rc<dyn EventStore>,
    /// Private execution inputs and original event payloads; never expose through read APIs.
    pub execution: Rc<dyn ExecutionStore>,
    pub artifacts: Rc<dyn ArtifactStore>,
    pub requests: Rc<dyn DocumentStore<Request>>,
    pub work_items: Rc<dyn DocumentStore<WorkItem>>,
    /// Who owns which work item; see claim_store.rs for why this is not part of the event log.
    pub claims: Rc<dyn ClaimStore>,
    /// Who may drive a run right now; see lease_store.rs. Claims cover items, leases cover runs.
    pub leases: Rc<dyn LeaseStore>,
    /// Long-term planning: plans, dependencies, risks, decisions and their journal.
    pub plan: PlanStores,
    /// The workflow definitions runs were started on, by `(id, version)`; see workflow_store.rs.
    pub workflows: Rc<dyn WorkflowVersionStore>,
    /// Tool-call telemetry from native pre-tool hooks (#1000), per run and session. Files on every
    /// backend. Absent on stores built before it, and on Windows.
    pub tool_telemetry: Option<Rc<dyn ToolTelemetryStore>>,
    /// Project memory's journal (#1394, experimental flag `project-memory`). Files on every durable
    /// backend. Nothing touches it while the flag is off.
    pub memory: Option<Rc<dyn MemoryJournal>>,
    /// Peer mailboxes (#375, experimental flag `peer-collaboration`). Files on every durable
    /// backend. Nothing touches it while the flag is off.
    pub peers: Option<Rc<dyn MailboxJournal>>,
    /// The bytes of pictures and audio agents returned (#2536, incubating flag `remote-files`). Files on
    /// every durable backend. Nothing is put in it while the flag is off.
    pub media: Option<Rc<dyn MediaStore>>,
    /// What this backend guarantees beyond the baseline contracts (#338).
    pub capabilities: Option<StoreCapabilityMatrix>,
    /// Present only on a backend that can commit several metadata collections together.
    pub unit_of_work: Option<Rc<dyn UnitOfWork>>,
    /// Release what the backend holds open (a database connection). Absent when there is nothing to
    /// release.
    pub close: Option<Rc<dyn Fn()>>,
}

/// `logger` receives what the file-backed stores notice and survive: torn log lines, stale locks.
/// Refuses a store recorded for SQLite: its file metadata is no longer current.
pub fn file_stores(dir: &str, clock: Option<Rc<dyn Clock>>, logger: Option<Rc<dyn Logger>>) -> Result<Stores> {
    refuse_other_backend(dir, StoreBackend::File)?;
    let file = |name: &str| node_path::join(&[dir, name]);
    let clock = clock.unwrap_or_else(system_clock);
    let events = Rc::new(JsonlEventStore::new(dir, clock.clone(), logger.clone()));
    let execution: Rc<dyn ExecutionStore> = Rc::new(FileExecutionStore::new(dir));
    let workflows: Rc<dyn WorkflowVersionStore> = Rc::new(FileWorkflowVersionStore::new(dir));
    Ok(Stores {
        events: Rc::new(ProtectedEventStore::new(
            events,
            execution.clone(),
            Some(workflows.clone()),
        )),
        execution,
        artifacts: Rc::new(FileArtifactStore::new(dir, logger.clone())),
        requests: Rc::new(JsonFileDocumentStore::new(file("requests.json"), parse)),
        work_items: Rc::new(JsonFileDocumentStore::new(file("work-items.json"), parse)),
        claims: Rc::new(FileClaimStore::new(dir)),
        leases: Rc::new(FileLeaseStore::new(dir, clock.clone())),
        plan: file_plan_stores(dir, Some(clock.clone()), logger.clone()),
        workflows,
        tool_telemetry: file_tool_telemetry_store(dir).map(|store| Rc::new(store) as Rc<dyn ToolTelemetryStore>),
        memory: Some(Rc::new(JsonlMemoryJournal::new(dir, clock.clone(), logger.clone()))),
        peers: Some(Rc::new(JsonlMailboxJournal::new(dir, clock, logger))),
        media: Some(Rc::new(FileMediaStore::new(dir))),
        capabilities: Some(FILE_STORE_CAPABILITIES),
        unit_of_work: None,
        close: None,
    })
}

pub fn memory_stores(clock: Option<Rc<dyn Clock>>) -> Stores {
    let clock = clock.unwrap_or_else(system_clock);
    let events = Rc::new(InMemoryEventStore::new(clock.clone()));
    let execution: Rc<dyn ExecutionStore> = Rc::new(InMemoryExecutionStore::new());
    let workflows: Rc<dyn WorkflowVersionStore> = Rc::new(InMemoryWorkflowVersionStore::new());
    Stores {
        events: Rc::new(ProtectedEventStore::new(
            events,
            execution.clone(),
            Some(workflows.clone()),
        )),
        execution,
        artifacts: Rc::new(InMemoryArtifactStore::default()),
        requests: Rc::new(InMemoryDocumentStore::new()),
        work_items: Rc::new(InMemoryDocumentStore::new()),
        claims: Rc::new(InMemoryClaimStore::new()),
        leases: Rc::new(InMemoryLeaseStore::new(clock.clone())),
        plan: memory_plan_stores(Some(clock.clone())),
        workflows,
        tool_telemetry: Some(Rc::new(InMemoryToolTelemetryStore::new())),
        memory: Some(Rc::new(InMemoryMemoryJournal::new(clock.clone()))),
        peers: Some(Rc::new(InMemoryMailboxJournal::new(clock))),
        media: Some(Rc::new(InMemoryMediaStore::default())),
        capabilities: Some(MEMORY_STORE_CAPABILITIES),
        unit_of_work: None,
        close: None,
    }
}
