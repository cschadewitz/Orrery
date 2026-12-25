//! Small keyed document collections, and [`Stores`], the bundle the daemon runs on.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock, Logger, Result};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::artifact_store::ArtifactStore;
use crate::claim_store::ClaimStore;
use crate::event_store::EventStore;
use crate::execution_store::ExecutionStore;
use crate::lease_store::LeaseStore;
use crate::mailbox_store::MailboxJournal;
use crate::memory_store::MemoryJournal;
use crate::pending::{Request, WorkItem};
use crate::plan_store::PlanStores;
use crate::store_contracts::{StoreCapabilityMatrix, UnitOfWork, VersionedDocumentStore};
use crate::tool_telemetry_store::ToolTelemetryStore;
use crate::workflow_store::WorkflowVersionStore;

/// Something a collection holds: `T extends { id: string }`.
pub trait Document: Clone + Serialize + DeserializeOwned + 'static {
    fn id(&self) -> &str;
}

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
    let _ = (dir, clock, logger);
    todo!("STORE: file_stores")
}

pub fn memory_stores(clock: Option<Rc<dyn Clock>>) -> Stores {
    let _ = clock;
    todo!("STORE: memory_stores")
}
