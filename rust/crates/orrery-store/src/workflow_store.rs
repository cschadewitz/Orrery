//! Versioned workflow definitions (#179). A run is pinned to the workflow version it started on, so
//! the definition it started with has to outlive the file on disk: starting a run writes it here
//! under `(id, version)` the first time that pair is seen, and a resumed run reads it back rather
//! than whatever the file says now.
//!
//! New snapshots are encrypted files under `private-workflows/<id>@v<version>.json`, one for each
//! immutable thing. The write is exclusive (a temp file hard-linked into place), so two processes
//! seeing the same new version race harmlessly: the first definition written is the one kept. Old
//! plaintext `workflows/` records remain readable without silently rewriting existing data.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::Result;
use orrery_js::string::locale_compare;
use orrery_model::WorkflowDefinition;

#[async_trait(?Send)]
pub trait WorkflowVersionStore {
    /// The definition recorded for `(id, version)`, or `None` when none was.
    async fn get(&self, id: &str, version: &str) -> Result<Option<WorkflowDefinition>>;
    /// Record `def` under its id and version unless that pair is already recorded. True when this
    /// call wrote it.
    async fn put(&self, def: &WorkflowDefinition) -> Result<bool>;
    /// Every version recorded for `id`, in `localeCompare` order.
    async fn versions(&self, id: &str) -> Result<Vec<String>>;
}

type Versions = IndexMap<(String, String), WorkflowDefinition>;

#[derive(Clone, Default)]
pub struct InMemoryWorkflowVersionStore(Rc<RefCell<Versions>>);

impl InMemoryWorkflowVersionStore {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait(?Send)]
impl WorkflowVersionStore for InMemoryWorkflowVersionStore {
    async fn get(&self, id: &str, version: &str) -> Result<Option<WorkflowDefinition>> {
        Ok(self.0.borrow().get(&(id.to_owned(), version.to_owned())).cloned())
    }

    async fn put(&self, def: &WorkflowDefinition) -> Result<bool> {
        let key = (def.id.clone(), def.version.clone());
        let mut defs = self.0.borrow_mut();
        let new = !defs.contains_key(&key);
        if new {
            defs.insert(key, def.clone());
        }
        Ok(new)
    }

    async fn versions(&self, id: &str) -> Result<Vec<String>> {
        let mut versions: Vec<_> = self
            .0
            .borrow()
            .values()
            .filter(|def| def.id == id)
            .map(|def| def.version.clone())
            .collect();
        versions.sort_by(|a, b| locale_compare(a, b));
        Ok(versions)
    }
}
