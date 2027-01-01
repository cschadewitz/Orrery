//! Safe admission index. Authoritative command bytes live in the existing ExecutionStore.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, OrreryError, Result, Work, finish};
use orrery_js::uri;
use orrery_schema::Parse as _;
use orrery_store::{Document, DocumentStore, InMemoryDocumentStore, JsonFileDocumentStore};
use orrery_sys::durable_file::sync_directory;
use orrery_sys::file_lock::{FileLockOptions, with_file_lock};
use orrery_sys::{fs, path};

use crate::generated::Admission;

impl Document for Admission {
    fn id(&self) -> &str {
        &self.id
    }
}

#[async_trait(?Send)]
pub trait AdmissionStore {
    fn records(&self) -> &Rc<dyn DocumentStore<Admission>>;
    /// Serializes the entire reconcile operation across service instances/processes.
    /// [`with_admission_lock`] gets a value out of it.
    async fn lock(&self, id: &str, action: Work<'_>) -> Result<()>;
}

/// `store.lock(id, action)`, with what `action` returned.
pub async fn with_admission_lock<T>(
    store: &dyn AdmissionStore,
    id: &str,
    action: impl AsyncFnOnce() -> Result<T>,
) -> Result<T> {
    orrery_base::carry(action, async |action| store.lock(id, action).await).await
}

pub struct FileAdmissionStore {
    store_dir: String,
    records: Rc<dyn DocumentStore<Admission>>,
}

impl FileAdmissionStore {
    pub fn new(store_dir: impl Into<String>) -> Self {
        let store_dir = store_dir.into();
        Self {
            records: Rc::new(DurableAdmissionDocuments::new(&store_dir)),
            store_dir,
        }
    }
}

#[async_trait(?Send)]
impl AdmissionStore for FileAdmissionStore {
    fn records(&self) -> &Rc<dyn DocumentStore<Admission>> {
        &self.records
    }

    async fn lock(&self, id: &str, action: Work<'_>) -> Result<()> {
        let dir = path::join(&[&self.store_dir, "request-admission-locks"]);
        let action_failed = Cell::new(false);
        let locked = async {
            fs::mkdir_all(&dir).await?;
            let lock = path::join(&[&dir, &format!("{}.lock", uri::encode_component(id))]);
            with_file_lock(&lock, &FileLockOptions::default(), async |_| {
                let done = action().await;
                action_failed.set(done.is_err());
                done
            })
            .await
        };
        locked.await.map_err(|error: OrreryError| {
            if action_failed.get() {
                return error;
            }
            let code = match error.code() {
                ErrorCode::StoreLockTimeout => ErrorCode::StoreLockTimeout,
                _ => ErrorCode::StoreWrite,
            };
            OrreryError::new(code, "Request admission lock is unavailable")
        })
    }
}

/// The admission acknowledgment includes durability of the directory entry after rename.
#[derive(Clone)]
struct DurableAdmissionDocuments {
    store_dir: Rc<str>,
    file: JsonFileDocumentStore<Admission>,
}

impl DurableAdmissionDocuments {
    fn new(store_dir: &str) -> Self {
        let file = path::join(&[store_dir, "request-admissions.json"]);
        Self {
            store_dir: store_dir.into(),
            file: JsonFileDocumentStore::new(file, |value| Ok(Admission::parse(&value)?)),
        }
    }
}

#[async_trait(?Send)]
impl DocumentStore<Admission> for DurableAdmissionDocuments {
    fn versioned(&self) -> Option<Rc<dyn orrery_store::VersionedDocumentStore<Admission>>> {
        self.file.versioned()
    }

    async fn get(&self, id: &str) -> Result<Option<Admission>> {
        self.file.get(id).await
    }

    async fn put(&self, record: Admission) -> Result<()> {
        let store = self.clone();
        finish(async move {
            store.file.put(record).await?;
            Ok(sync_directory(&*store.store_dir).await?)
        })
        .await
    }

    async fn put_many(&self, records: Vec<Admission>) -> Result<()> {
        self.file.put_many(records).await
    }

    async fn delete(&self, id: &str) -> Result<()> {
        self.file.delete(id).await
    }

    async fn list(&self) -> Result<Vec<Admission>> {
        self.file.list().await
    }
}

/// Test/ephemeral implementation; never a production acceptance ledger.
pub struct MemoryAdmissionStore {
    records: Rc<dyn DocumentStore<Admission>>,
    pending: RefCell<HashMap<String, Rc<tokio::sync::Mutex<()>>>>,
}

impl Default for MemoryAdmissionStore {
    fn default() -> Self {
        Self {
            records: Rc::new(InMemoryDocumentStore::<Admission>::default()),
            pending: RefCell::default(),
        }
    }
}

#[async_trait(?Send)]
impl AdmissionStore for MemoryAdmissionStore {
    fn records(&self) -> &Rc<dyn DocumentStore<Admission>> {
        &self.records
    }

    async fn lock(&self, id: &str, action: Work<'_>) -> Result<()> {
        // A Tokio mutex is fair: it goes to whoever has waited longest.
        let turn = self.pending.borrow_mut().entry(id.to_owned()).or_default().clone();
        let done = {
            let _held = turn.lock().await;
            action().await
        };
        let mut pending = self.pending.borrow_mut();
        // The map's and this one: nobody else waits, so nobody needs the entry.
        if Rc::strong_count(&turn) == 2 {
            pending.remove(id);
        }
        done
    }
}
