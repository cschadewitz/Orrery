//! Versioned contracts for the eleven store seams (#338).
//!
//! `docs/contracts/store-contracts-v1.md` is the prose contract for each seam: identity, ordering,
//! durability, retention, errors, and which data is authoritative versus derived.
//!
//! Nothing here changes what is on disk. A document's version is a hash of its content, computed
//! when it is read, so compare-and-swap works on every existing collection file without a new
//! field or a format change.
//!
//! A capability a backend does not have is an explicit `NOT_SUPPORTED` error, never a silently
//! weaker guarantee: [`require_store_capability`], [`as_versioned_document_store`] and
//! [`run_unit_of_work`] are the gates.

use std::cmp::Ordering;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, LocalBoxFuture, OrreryError, Result};
use orrery_js::{json, string};
use sha2::{Digest, Sha256};

use crate::document_store::{Document, DocumentStore, Stores};
use crate::pending::{Decision, Dependency, Plan, Request, Risk, WorkItem};

/// The contract version each seam's implementations satisfy. A change that weakens or alters a
/// documented guarantee bumps the seam's number and the contract document; adding an optional
/// capability does not. This is the *interface* contract, independent of the on-disk store format
/// epoch.
pub const STORE_CONTRACT_VERSIONS: [(StoreSeam, i64); 11] = [
    (StoreSeam::Event, 1),
    (StoreSeam::Artifact, 1),
    (StoreSeam::Document, 1),
    (StoreSeam::Claim, 1),
    (StoreSeam::Lease, 1),
    (StoreSeam::Journal, 1),
    (StoreSeam::WorkflowVersion, 1),
    (StoreSeam::MemoryJournal, 1),
    (StoreSeam::IntakeJournal, 1),
    (StoreSeam::MailboxJournal, 1),
    (StoreSeam::HookJournal, 1),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StoreSeam {
    Event,
    Artifact,
    Document,
    Claim,
    Lease,
    Journal,
    WorkflowVersion,
    MemoryJournal,
    IntakeJournal,
    /// Peer mailboxes (#375, experimental flag `peer-collaboration`).
    MailboxJournal,
    HookJournal,
}

impl StoreSeam {
    pub fn as_str(self) -> &'static str {
        match self {
            StoreSeam::Event => "event",
            StoreSeam::Artifact => "artifact",
            StoreSeam::Document => "document",
            StoreSeam::Claim => "claim",
            StoreSeam::Lease => "lease",
            StoreSeam::Journal => "journal",
            StoreSeam::WorkflowVersion => "workflowVersion",
            StoreSeam::MemoryJournal => "memoryJournal",
            StoreSeam::IntakeJournal => "intakeJournal",
            StoreSeam::MailboxJournal => "mailboxJournal",
            StoreSeam::HookJournal => "hookJournal",
        }
    }
}

/// Optional guarantees. The baseline contract of each seam holds for every backend; these are the
/// ones a backend may or may not offer, and a caller that needs one asks for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StoreCapability {
    /// State survives the process: a reopened store reads what an acknowledged write wrote.
    Durable,
    /// Every guarantee below holds between processes sharing the store, not just within one.
    CrossProcess,
    /// `DocumentStore` exposes content versions and compare-and-swap (`VersionedDocumentStore`).
    DocumentVersioned,
    /// `query` serves typed equality queries with deterministic id pagination natively.
    DocumentQuery,
    /// `put_many` is all-or-nothing within one collection: no reader sees part of the batch.
    DocumentBatchAtomic,
    /// Writes across several metadata collections commit or roll back together.
    MetadataUnitOfWork,
    /// Correlated, idempotent journal publication under a fence.
    EventDurableUnique,
    /// A bounded, verifiable snapshot of a run's public history.
    EventObservation,
    /// `ArtifactStore::put` refuses a body whose SHA-256 is not the artifact's `contentHash`.
    ArtifactVerifiedContent,
    /// Blobs no index record points at can be listed for reclaim.
    ArtifactOrphanInventory,
    /// The peer mailbox journal survives the process: peer collaboration may run (#375).
    MailboxDurable,
}

pub const STORE_CAPABILITIES: [StoreCapability; 11] = [
    StoreCapability::Durable,
    StoreCapability::CrossProcess,
    StoreCapability::DocumentVersioned,
    StoreCapability::DocumentQuery,
    StoreCapability::DocumentBatchAtomic,
    StoreCapability::MetadataUnitOfWork,
    StoreCapability::EventDurableUnique,
    StoreCapability::EventObservation,
    StoreCapability::ArtifactVerifiedContent,
    StoreCapability::ArtifactOrphanInventory,
    StoreCapability::MailboxDurable,
];

impl StoreCapability {
    pub fn as_str(self) -> &'static str {
        match self {
            StoreCapability::Durable => "durable",
            StoreCapability::CrossProcess => "crossProcess",
            StoreCapability::DocumentVersioned => "document.versioned",
            StoreCapability::DocumentQuery => "document.query",
            StoreCapability::DocumentBatchAtomic => "document.batchAtomic",
            StoreCapability::MetadataUnitOfWork => "metadata.unitOfWork",
            StoreCapability::EventDurableUnique => "event.durableUnique",
            StoreCapability::EventObservation => "event.observation",
            StoreCapability::ArtifactVerifiedContent => "artifact.verifiedContent",
            StoreCapability::ArtifactOrphanInventory => "artifact.orphanInventory",
            StoreCapability::MailboxDurable => "mailbox.durable",
        }
    }
}

/// What one backend offers: its name, the contract versions it meets, and each capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoreCapabilityMatrix {
    pub backend: &'static str,
    pub contracts: [(StoreSeam, i64); 11],
    offered: &'static [StoreCapability],
}

impl StoreCapabilityMatrix {
    /// A matrix that meets every contract at its current version and offers only `offered`.
    pub const fn new(backend: &'static str, offered: &'static [StoreCapability]) -> Self {
        StoreCapabilityMatrix {
            backend,
            contracts: STORE_CONTRACT_VERSIONS,
            offered,
        }
    }

    /// `matrix.capabilities[capability]`.
    pub fn offers(&self, capability: StoreCapability) -> bool {
        self.offered.contains(&capability)
    }
}

/// The in-process reference backend. Nothing outlives the process; nothing is shared with another.
pub const MEMORY_STORE_CAPABILITIES: StoreCapabilityMatrix = StoreCapabilityMatrix::new(
    "memory",
    &[
        StoreCapability::DocumentVersioned,
        StoreCapability::DocumentBatchAtomic,
        StoreCapability::EventDurableUnique,
        StoreCapability::EventObservation,
    ],
);

/// The file backend ([`file_stores`](crate::file_stores)). Durable and safe across processes, one
/// collection file per document type, so a batch is atomic within a collection (one rename) but not
/// across them.
pub const FILE_STORE_CAPABILITIES: StoreCapabilityMatrix = StoreCapabilityMatrix::new(
    "file",
    &[
        StoreCapability::Durable,
        StoreCapability::CrossProcess,
        StoreCapability::DocumentVersioned,
        StoreCapability::DocumentBatchAtomic,
        StoreCapability::EventDurableUnique,
        StoreCapability::EventObservation,
        StoreCapability::ArtifactVerifiedContent,
        StoreCapability::ArtifactOrphanInventory,
        StoreCapability::MailboxDurable,
    ],
);

/// The SQLite metadata backend (#339). Every metadata collection, the event log, the plan journal
/// and the artifact index are one database, so a batch is one transaction and collections can
/// commit together. Artifact bytes stay content-addressed files.
pub const SQLITE_STORE_CAPABILITIES: StoreCapabilityMatrix = StoreCapabilityMatrix::new(
    "sqlite",
    &[
        StoreCapability::Durable,
        StoreCapability::CrossProcess,
        StoreCapability::DocumentVersioned,
        StoreCapability::DocumentQuery,
        StoreCapability::DocumentBatchAtomic,
        StoreCapability::MetadataUnitOfWork,
        StoreCapability::EventDurableUnique,
        StoreCapability::EventObservation,
        StoreCapability::ArtifactVerifiedContent,
        StoreCapability::ArtifactOrphanInventory,
        StoreCapability::MailboxDurable,
    ],
);

/// `NOT_SUPPORTED` unless the backend offers `capability`.
pub fn require_store_capability(matrix: &StoreCapabilityMatrix, capability: StoreCapability) -> Result<()> {
    if matrix.offers(capability) {
        return Ok(());
    }
    Err(unsupported(capability, Some(matrix.backend)))
}

pub fn unsupported(capability: StoreCapability, backend: Option<&str>) -> OrreryError {
    let capability = capability.as_str();
    let (named, details) = match backend.filter(|name| !name.is_empty()) {
        Some(backend) => (
            format!(" \"{backend}\""),
            serde_json::json!({ "capability": capability, "backend": backend }),
        ),
        None => (String::new(), serde_json::json!({ "capability": capability })),
    };
    OrreryError::new(
        ErrorCode::NotSupported,
        format!("store backend{named} does not support {capability}"),
    )
    .with_details(details)
}

// ------------------------------------------------------- versioned documents

/// An opaque document version (an ETag). Callers compare versions for equality and hand them back;
/// they never parse or order them. The memory and file backends derive it from the document's
/// content, so it changes exactly when the stored document changes.
pub type DocumentVersion = String;

#[derive(Clone, Debug, PartialEq)]
pub struct VersionedDocument<T> {
    pub doc: T,
    pub version: DocumentVersion,
}

/// The outcome of a conditional write. Losing a race is an outcome, not a fault, the same as a lost
/// claim: `Conflict` carries what is stored now (or `None` when nothing is), so the caller can
/// rebase and retry without a second read.
#[derive(Clone, Debug, PartialEq)]
pub enum ConditionalWriteResult<T> {
    /// `ok: true`, with the version now stored; `None` after a delete.
    Written(Option<DocumentVersion>),
    /// `ok: false`.
    Conflict { current: Option<VersionedDocument<T>> },
}

impl<T> ConditionalWriteResult<T> {
    pub fn ok(&self) -> bool {
        matches!(self, ConditionalWriteResult::Written(_))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DocumentQuery {
    /// Equality on top-level scalar fields, by their name in the document. Every listed field must
    /// match.
    pub r#where: Vec<(&'static str, Json)>,
    /// At most this many documents. `None` means every match. Must be a positive integer.
    pub limit: Option<i64>,
    /// Cursor: only documents whose id sorts after this one (code-unit order).
    pub after: Option<String>,
}

/// One page, in ascending id order (code-unit order, not locale order, so it is the same
/// everywhere).
#[derive(Clone, Debug, PartialEq)]
pub struct DocumentPage<T> {
    pub items: Vec<T>,
    /// Pass as `after` for the next page; `None` when this page was the last.
    pub next: Option<String>,
}

/// What a collection offers when its `versioned()` is `Some`.
#[async_trait(?Send)]
pub trait VersionedDocumentStore<T: Document>: DocumentStore<T> {
    async fn get_versioned(&self, id: &str) -> Result<Option<VersionedDocument<T>>>;
    /// Write `doc` only while the stored version is `expected`; `None` means "only if absent". The
    /// check and the write are one atomic step, across processes when the backend is
    /// `crossProcess`, so two writers holding the same version cannot both succeed when each
    /// changes the document. A write of content equal to what is stored leaves a content version
    /// unchanged, so it does not consume the version (see the contract doc).
    async fn put_if_version(&self, doc: T, expected: Option<&str>) -> Result<ConditionalWriteResult<T>>;
    /// Delete `id` only while the stored version is `expected`.
    async fn delete_if_version(&self, id: &str, expected: &str) -> Result<ConditionalWriteResult<T>>;
    async fn query(&self, query: DocumentQuery) -> Result<DocumentPage<T>>;
}

/// The versioned view of a collection, or `NOT_SUPPORTED`. There is deliberately no adapter that
/// emulates compare-and-swap over plain `get`/`put`: that would be a read-then-write race dressed
/// up as a guarantee.
pub fn as_versioned_document_store<T: Document>(
    store: Rc<dyn DocumentStore<T>>,
) -> Result<Rc<dyn VersionedDocumentStore<T>>> {
    store
        .versioned()
        .ok_or_else(|| unsupported(StoreCapability::DocumentVersioned, None))
}

/// Typed query over any collection. Uses the store's own `query` when it has one; otherwise filters
/// `list()`. The fallback is a compatibility adapter for existing consumers: it gives the same
/// answer, at the cost of reading the collection.
pub async fn query_documents<T: Document>(
    store: &dyn DocumentStore<T>,
    query: DocumentQuery,
) -> Result<DocumentPage<T>> {
    match store.versioned() {
        Some(versioned) => versioned.query(query).await,
        None => page_documents(store.list().await?, &query),
    }
}

/// Apply a query to a materialized collection. Shared by the reference backends and the adapter.
pub fn page_documents<T: Document>(
    docs: impl IntoIterator<Item = T>,
    query: &DocumentQuery,
) -> Result<DocumentPage<T>> {
    if let Some(limit) = query.limit
        && !(1..=MAX_SAFE_INTEGER).contains(&limit)
    {
        return Err(OrreryError::plain(format!(
            "document query limit must be a positive integer, got {limit}"
        )));
    }
    let matches = |doc: &T| {
        if query.r#where.is_empty() {
            return true;
        }
        let fields = json::to_value(doc);
        // `===`: an object or array never equals another one, and an absent field is no value.
        query.r#where.iter().all(|(name, wanted)| {
            !wanted.is_object() && !wanted.is_array() && fields.get(*name).is_some_and(|value| value == wanted)
        })
    };
    let mut items: Vec<T> = docs
        .into_iter()
        .filter(|doc| {
            query
                .after
                .as_deref()
                .is_none_or(|after| compare_ids(doc.id(), after).is_gt())
        })
        .filter(matches)
        .collect();
    items.sort_by(|a, b| compare_ids(a.id(), b.id()));
    let mut next = None;
    if let Some(limit) = query.limit.and_then(|limit| usize::try_from(limit).ok())
        && items.len() > limit
    {
        items.truncate(limit);
        next = items.last().map(|doc| doc.id().to_owned());
    }
    Ok(DocumentPage { items, next })
}

/// `Number.MAX_SAFE_INTEGER`.
pub(crate) const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;

/// Code-unit order: deterministic across hosts and locales, unlike `localeCompare`.
pub fn compare_ids(a: &str, b: &str) -> Ordering {
    string::compare(a, b)
}

/// The content version of a document: SHA-256 of its JSON with object keys sorted, so key order and
/// absent fields do not change it. Backends that store documents as JSON derive it on read, which
/// is what keeps compare-and-swap free of any on-disk change.
pub fn document_version<T: serde::Serialize + ?Sized>(doc: &T) -> DocumentVersion {
    let mut value = json::to_value(doc);
    sort_keys(&mut value);
    // JavaScript puts keys that are array indexes first however they were inserted.
    json::normalize(&mut value);
    hex::encode(Sha256::digest(json::stringify(&value).as_bytes()))
}

fn sort_keys(value: &mut Json) {
    match value {
        Json::Array(items) => items.iter_mut().for_each(sort_keys),
        Json::Object(fields) => {
            let mut entries: Vec<_> = std::mem::take(fields).into_iter().collect();
            entries.sort_by(|(a, _), (b, _)| compare_ids(a, b));
            entries.iter_mut().for_each(|(_, value)| sort_keys(value));
            fields.extend(entries);
        }
        _ => {}
    }
}

// --------------------------------------------------------------- unit of work

/// The metadata collections a unit of work may write together. Blobs (artifacts), the event log and
/// agent providers are outside it on purpose: there is no transaction across external blobs and
/// providers, so a caller that writes a blob first and metadata second must treat the blob as
/// unreferenced until the metadata commits.
#[derive(Clone)]
pub struct MetadataCollections {
    pub requests: Rc<dyn DocumentStore<Request>>,
    pub work_items: Rc<dyn DocumentStore<WorkItem>>,
    pub plans: Rc<dyn DocumentStore<Plan>>,
    pub dependencies: Rc<dyn DocumentStore<Dependency>>,
    pub risks: Rc<dyn DocumentStore<Risk>>,
    pub decisions: Rc<dyn DocumentStore<Decision>>,
}

pub type MetadataWork<'a> = Box<dyn FnOnce(MetadataCollections) -> LocalBoxFuture<'a, Result<()>> + 'a>;

/// Run `work` so that every write it makes through its collections commits together, or none does
/// when it fails. A backend offers it by implementing this; one that cannot leaves it out.
#[async_trait(?Send)]
pub trait UnitOfWork {
    async fn run(&self, work: MetadataWork<'_>) -> Result<()>;
}

/// Run `work` as one unit of work, or `NOT_SUPPORTED` when the backend cannot promise it.
pub async fn run_unit_of_work<R>(
    stores: &Stores,
    work: impl AsyncFnOnce(MetadataCollections) -> Result<R>,
) -> Result<R> {
    let Some(unit) = &stores.unit_of_work else {
        let backend = stores.capabilities.map(|matrix| matrix.backend);
        return Err(unsupported(StoreCapability::MetadataUnitOfWork, backend));
    };
    let mut value = None;
    let slot = &mut value;
    unit.run(Box::new(move |tx| {
        Box::pin(async move {
            *slot = Some(work(tx).await?);
            Ok(())
        })
    }))
    .await?;
    value.ok_or_else(|| OrreryError::plain("the work was reported as done but never ran"))
}
