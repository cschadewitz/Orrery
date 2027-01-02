//! Durable exact root ownership, merged under a cross-process mutex for daemon and local Request admissions.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{ErrorCode, InFlight, OrreryError, Promise, Result, json};
use serde::Deserialize;

use crate::generated::auth_ownership::OWNERSHIP_FILE_SCHEMA;
use crate::private_file::{self, replace_private_file};

/// Root run id to the principal that owns it.
type Owners = IndexMap<String, String>;

#[derive(Deserialize)]
struct OwnershipFile {
    runs: Owners,
}

struct Change {
    run_id: String,
    principal_id: String,
    remove: bool,
}

struct DiskCache {
    stamp: String,
    runs: Rc<Owners>,
}

/// A handle: clones share one store.
#[derive(Clone)]
pub struct OwnershipStore(Rc<Inner>);

struct Inner {
    file: Option<PathBuf>,
    runs: RefCell<Owners>,
    /// Settles when every write queued so far has ended, however it ended.
    writing: RefCell<Promise<()>>,
    pending: RefCell<HashMap<String, Rc<Change>>>,
    writes: RefCell<HashMap<String, (u64, Promise<Result<()>>)>>,
    next_write: Cell<u64>,
    disk_cache: RefCell<Option<DiskCache>>,
    last_error: RefCell<Option<OrreryError>>,
}

impl OwnershipStore {
    /// Whether both handles share one store.
    pub fn is_same(&self, other: &OwnershipStore) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    pub fn in_memory() -> Self {
        Self::over(None)
    }

    pub fn open(file: impl Into<PathBuf>) -> Result<Self> {
        let store = Self::over(Some(file.into()));
        let runs = store.0.read_disk(false)?;
        store.0.runs.replace((*runs).clone());
        Ok(store)
    }

    fn over(file: Option<PathBuf>) -> Self {
        OwnershipStore(Rc::new(Inner {
            file,
            runs: RefCell::default(),
            writing: RefCell::new(Promise::resolved(())),
            pending: RefCell::default(),
            writes: RefCell::default(),
            next_write: Cell::new(0),
            disk_cache: RefCell::default(),
            last_error: RefCell::default(),
        }))
    }

    /// Fails when the file is there and cannot be read or is not an ownership file.
    pub fn owner(&self, root_run_id: &str) -> Result<Option<String>> {
        let inner = &*self.0;
        if inner.file.is_none() {
            return Ok(inner.runs.borrow().get(root_run_id).cloned());
        }
        let durable = inner.read_disk(false)?.get(root_run_id).cloned();
        let pending = inner.pending.borrow().get(root_run_id).cloned();
        Ok(owner_with(durable, pending.as_deref()))
    }

    /// One consistent `owner` for many roots (#367): the file is read once and every lookup is
    /// answered from that read, so a check over several roots never mixes two states of it.
    pub fn owner_view(&self) -> Result<OwnerView> {
        let inner = &*self.0;
        Ok(match inner.file {
            None => OwnerView {
                durable: Rc::new(inner.runs.borrow().clone()),
                pending: HashMap::new(),
            },
            Some(_) => OwnerView {
                durable: inner.read_disk(false)?,
                pending: inner.pending.borrow().clone(),
            },
        })
    }

    /// Whether `principal_id` is the root's durable owner right now: the file is read again, and a
    /// missing or unreadable record is `false`. For a check that must sit in the same turn as the act it guards (#701).
    pub fn is_durable_owner_now(&self, root_run_id: &str, principal_id: &str) -> bool {
        self.0
            .read_disk(true)
            .is_ok_and(|runs| runs.get(root_run_id).is_some_and(|owner| owner == principal_id))
    }

    /// Only durable ownership is evidence. Verification never records or repairs attribution.
    pub async fn verify(&self, root_run_id: &str, principal_id: &str) -> Result<()> {
        let check = || match self.0.read_disk(true)?.get(root_run_id) {
            Some(owner) if owner == principal_id => Ok(()),
            _ => Err(OrreryError::new(
                ErrorCode::RunState,
                "exact durable run ownership is unavailable",
            )),
        };
        // Refuse missing files before acquiring the file mutex; pending attribution is
        // deliberately ignored even when a writer is queued in this process.
        check()?;
        let Some(file) = &self.0.file else { return Ok(()) };
        private_file::locked(file, async || {
            check()?;
            private_file::sync(file).map_err(|error| {
                OrreryError::new(ErrorCode::StoreWrite, "run ownership durability could not be verified")
                    .with_details(json!({}))
                    .with_cause(error)
            })?;
            check()
        })
        .await
    }

    /// The first durable owner wins. Pending attribution is visible in-process until flush.
    pub fn record(&self, root_run_id: &str, principal_id: &str) -> Result<()> {
        let change = || Change {
            run_id: root_run_id.to_owned(),
            principal_id: principal_id.to_owned(),
            remove: false,
        };
        match self.owner(root_run_id)? {
            Some(owner) if !owner.is_empty() => {
                let unsettled =
                    self.0.last_error.borrow().is_some() || self.0.pending.borrow().contains_key(root_run_id);
                if owner == principal_id && unsettled {
                    self.persist(change());
                }
            }
            _ => {
                self.0
                    .runs
                    .borrow_mut()
                    .insert(root_run_id.to_owned(), principal_id.to_owned());
                self.persist(change());
            }
        }
        Ok(())
    }

    /// Correction only, never a takeover.
    pub fn forget(&self, root_run_id: &str, principal_id: &str) -> Result<()> {
        if self.owner(root_run_id)?.as_deref() != Some(principal_id) {
            return Ok(());
        }
        self.0.runs.borrow_mut().shift_remove(root_run_id);
        self.persist(Change {
            run_id: root_run_id.to_owned(),
            principal_id: principal_id.to_owned(),
            remove: true,
        });
        Ok(())
    }

    /// Why the last write failed, until one succeeds.
    pub fn last_error(&self) -> Option<OrreryError> {
        self.0.last_error.borrow().clone()
    }

    /// Resolves once this run's attribution is on disk, and fails if it could not be written.
    pub async fn flush(&self, run_id: &str) -> Result<()> {
        let write = self.0.writes.borrow().get(run_id).map(|(_, write)| write.clone());
        let Some(write) = write else { return Ok(()) };
        write
            .await
            .map_err(|_| OrreryError::new(ErrorCode::StoreWrite, "run ownership could not be persisted"))
    }

    /// Resolves once every write queued before this call has ended. A write queued later is not waited
    /// for, and a failure is the write's own (`flush`).
    pub async fn settle(&self) {
        let writing = self.0.writing.borrow().clone();
        writing.await;
    }

    fn persist(&self, change: Change) {
        let Some(file) = self.0.file.clone() else { return };
        let change = Rc::new(change);
        let run_id = change.run_id.clone();
        self.0.pending.borrow_mut().insert(run_id.clone(), change.clone());
        let id = self.0.next_write.get();
        self.0.next_write.set(id + 1);
        let earlier = self.0.writing.borrow().clone();
        let inner = self.0.clone();
        let in_flight = InFlight::new();
        let write = Promise::spawn(async move {
            let _in_flight = in_flight;
            earlier.await;
            let written = inner.write(&file, &change).await;
            match &written {
                Ok(()) => {
                    let mut writes = inner.writes.borrow_mut();
                    if writes.get(&change.run_id).is_some_and(|(own, _)| *own == id) {
                        writes.remove(&change.run_id);
                    }
                }
                Err(error) => {
                    inner.last_error.replace(Some(error.clone()));
                }
            }
            written
        });
        self.0.writes.borrow_mut().insert(run_id, (id, write.clone()));
        // A failed attribution must not poison later independent writes. The exact write keeps its
        // failure for `flush`.
        *self.0.writing.borrow_mut() = Promise::spawn(async move {
            let _ = write.await;
        });
    }
}

/// `OwnershipStore::owner_view`'s answer.
pub struct OwnerView {
    durable: Rc<Owners>,
    pending: HashMap<String, Rc<Change>>,
}

impl OwnerView {
    pub fn owner(&self, root_run_id: &str) -> Option<String> {
        owner_with(
            self.durable.get(root_run_id).cloned(),
            self.pending.get(root_run_id).map(|change| &**change),
        )
    }
}

fn owner_with(durable: Option<String>, pending: Option<&Change>) -> Option<String> {
    match pending {
        Some(change) if change.remove && durable.as_ref() == Some(&change.principal_id) => None,
        Some(change) if !change.remove => durable.or_else(|| Some(change.principal_id.clone())),
        _ => durable,
    }
}

impl Inner {
    async fn write(&self, file: &Path, change: &Rc<Change>) -> Result<()> {
        private_file::create_parent(file)?;
        private_file::locked(file, async || {
            let mut current = (*self.read_disk(true)?).clone();
            if change.remove {
                if current.get(&change.run_id) == Some(&change.principal_id) {
                    current.shift_remove(&change.run_id);
                }
            } else if !current.contains_key(&change.run_id) {
                current.insert(change.run_id.clone(), change.principal_id.clone());
            }
            let text = orrery_js::json::stringify(&json!({ "version": 1, "runs": current }));
            replace_private_file(file, &format!("{text}\n"))?;
            private_file::sync(file)?;
            self.disk_cache.take();
            self.runs.replace(current);
            let mut pending = self.pending.borrow_mut();
            if pending.get(&change.run_id).is_some_and(|own| Rc::ptr_eq(own, change)) {
                pending.remove(&change.run_id);
            }
            self.last_error.take();
            Ok(())
        })
        .await
    }

    fn read_disk(&self, force: bool) -> Result<Rc<Owners>> {
        let Some(file) = &self.file else {
            return Ok(Rc::new(self.runs.borrow().clone()));
        };
        let stat = match private_file::stat(file) {
            Err(error) if error.errno() == Some("ENOENT") => {
                self.disk_cache.take();
                return Ok(Rc::default());
            }
            stat => stat?,
        };
        let stamp = private_file::stamp(&stat);
        if let Some(cache) = &*self.disk_cache.borrow()
            && !force
            && cache.stamp == stamp
        {
            return Ok(cache.runs.clone());
        }
        let text = match private_file::read(file) {
            Err(error) if error.errno() == Some("ENOENT") => {
                self.disk_cache.take();
                return Ok(Rc::default());
            }
            text => text?,
        };
        let parsed = orrery_js::json::parse(&text).map_err(OrreryError::foreign)?;
        let parsed = OWNERSHIP_FILE_SCHEMA.parse(&parsed)?;
        let parsed: OwnershipFile = orrery_js::json::from_value(parsed).map_err(OrreryError::foreign)?;
        let runs = Rc::new(parsed.runs);
        self.disk_cache.replace(Some(DiskCache {
            stamp,
            runs: runs.clone(),
        }));
        Ok(runs)
    }
}
