//! [`sqlite_stores`] (#339): the store seams on one SQLite database at `<dir>/metadata.sqlite`.
//!
//! In SQLite: every metadata collection (requests, work items, plans, dependencies, risks, decisions),
//! the run event log, the plan journal and the artifact index. A unit of work can commit several
//! collections together (`metadata.unitOfWork`).
//!
//! Still files, deliberately:
//! - artifact bytes (content-addressed blobs; SQLite holds only their index);
//! - private execution records and pinned workflow versions, which are encrypted per record
//!   (`protected_file`) and keep that protection unchanged;
//! - tool-call telemetry (#1000), diagnostic records kept apart from the metadata;
//! - claims and leases, whose ownership callbacks write to other stores while the fence is held: an
//!   asynchronous callback cannot run inside a synchronous SQLite transaction without holding the
//!   database's write lock across it.
//!
//! This is not the default backend and changes nothing on disk for a workspace that does not open it. A
//! workspace moves to it with a switch ([`store_format_switch`](crate::store_format_switch)), which
//! records the backend and the database's id in the store's format marker.

use std::rc::Rc;

use orrery_base::{Clock, Logger, Result, node_path, system_clock};
use orrery_store::{
    FileClaimStore, FileExecutionStore, FileLeaseStore, FileMediaStore, FileWorkflowVersionStore, JsonlMailboxJournal,
    JsonlMemoryJournal, PlanStores, ProtectedEventStore, SQLITE_STORE_CAPABILITIES, StoreBackend, Stores,
    file_tool_telemetry_store, recorded_sqlite_binding, recorded_store_backend, refuse_other_backend,
};

use super::artifacts::sqlite_artifact_store;
use super::database::{SqliteDatabase, SqliteOptions, check_bound_sqlite_metadata};
use super::documents::SqliteDocumentStore;
use super::events::SqliteEventStore;
use super::journal::SqlitePlanJournal;
use super::unit_of_work::SqliteUnitOfWork;

/// The database file of a store on SQLite.
pub const SQLITE_METADATA_FILE: &str = "metadata.sqlite";

#[derive(Clone, Default)]
pub struct SqliteStoresOptions {
    pub database: SqliteOptions,
    pub clock: Option<Rc<dyn Clock>>,
    pub logger: Option<Rc<dyn Logger>>,
    /// Open the database even though the store records file metadata: only for maintenance that builds
    /// or checks a database beside the files (an import before the switch, the benchmark). A workspace
    /// never runs on such a database ([`store_backend`](orrery_store::store_backend)).
    pub unselected: bool,
}

/// The database under `dir`, opened as its workspace's metadata unless `unselected`. A store whose
/// marker records SQLite opens only the database bound to it, which must already exist: it is checked
/// first, changing nothing ([`check_bound_sqlite_metadata`]), so a lost or replaced database is refused
/// rather than created empty. A store with no marker yet (a test, a fresh directory) gets a new
/// database, as before.
pub(super) fn open_database(dir: &str, unselected: bool, options: SqliteOptions) -> Result<SqliteDatabase> {
    let file = node_path::join(&[dir, SQLITE_METADATA_FILE]);
    if !unselected {
        refuse_other_backend(dir, StoreBackend::Sqlite)?;
        if recorded_store_backend(dir) == Some(StoreBackend::Sqlite) {
            check_bound_sqlite_metadata(&file, dir, recorded_sqlite_binding(dir).as_deref())?;
        }
    }
    SqliteDatabase::new(&file, options)
}

/// The collections of one open database.
pub(super) struct Collections {
    pub(super) requests: SqliteDocumentStore<orrery_model::Request>,
    pub(super) work_items: SqliteDocumentStore<orrery_model::WorkItem>,
    pub(super) plans: SqliteDocumentStore<orrery_model::Plan>,
    pub(super) dependencies: SqliteDocumentStore<orrery_model::Dependency>,
    pub(super) risks: SqliteDocumentStore<orrery_model::Risk>,
    pub(super) decisions: SqliteDocumentStore<orrery_model::Decision>,
}

impl Collections {
    pub(super) fn new(db: &SqliteDatabase) -> Self {
        Collections {
            requests: SqliteDocumentStore::new(db.clone(), "requests"),
            work_items: SqliteDocumentStore::new(db.clone(), "workItems"),
            plans: SqliteDocumentStore::new(db.clone(), "plans"),
            dependencies: SqliteDocumentStore::new(db.clone(), "dependencies"),
            risks: SqliteDocumentStore::new(db.clone(), "risks"),
            decisions: SqliteDocumentStore::new(db.clone(), "decisions"),
        }
    }
}

/// A new connection on every call: two handles behave like two processes sharing the file.
pub fn sqlite_stores(dir: &str, options: SqliteStoresOptions) -> Result<Stores> {
    let db = open_database(dir, options.unselected, options.database)?;
    let clock = options.clock.unwrap_or_else(system_clock);
    let execution = Rc::new(FileExecutionStore::new(dir));
    let workflows = Rc::new(FileWorkflowVersionStore::new(dir));
    let events = Rc::new(SqliteEventStore::new(db.clone(), clock.clone()));
    let Collections {
        requests,
        work_items,
        plans,
        dependencies,
        risks,
        decisions,
    } = Collections::new(&db);
    let unit_of_work = SqliteUnitOfWork {
        db: db.clone(),
        requests: requests.collection.clone(),
        work_items: work_items.collection.clone(),
        plans: plans.collection.clone(),
        dependencies: dependencies.collection.clone(),
        risks: risks.collection.clone(),
        decisions: decisions.collection.clone(),
    };
    Ok(Stores {
        events: Rc::new(ProtectedEventStore::new(
            events,
            execution.clone(),
            Some(workflows.clone()),
        )),
        execution,
        artifacts: Rc::new(sqlite_artifact_store(dir, db.clone())),
        requests: Rc::new(requests),
        work_items: Rc::new(work_items),
        claims: Rc::new(FileClaimStore::new(dir)),
        leases: Rc::new(FileLeaseStore::new(dir, clock.clone())),
        plan: PlanStores {
            plans: Rc::new(plans),
            dependencies: Rc::new(dependencies),
            risks: Rc::new(risks),
            decisions: Rc::new(decisions),
            journal: Rc::new(SqlitePlanJournal::new(db.clone(), clock.clone())),
        },
        workflows,
        tool_telemetry: file_tool_telemetry_store(dir).map(|store| Rc::new(store) as _),
        // Files, not a table: a schema migration would make a released Orrery refuse this database.
        memory: Some(Rc::new(JsonlMemoryJournal::new(
            dir,
            clock.clone(),
            options.logger.clone(),
        ))),
        // Files too: the peer mailbox is a journal of its own, beside the database.
        peers: Some(Rc::new(JsonlMailboxJournal::new(dir, clock, options.logger))),
        media: Some(Rc::new(FileMediaStore::new(dir))),
        capabilities: Some(SQLITE_STORE_CAPABILITIES),
        unit_of_work: Some(Rc::new(unit_of_work)),
        close: Some(Rc::new(move || db.close())),
    })
}
