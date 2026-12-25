//! Versioned workflow definitions (#179). A run is pinned to the workflow version it started on, so
//! the definition it started with has to outlive the file on disk: starting a run writes it here
//! under `(id, version)` the first time that pair is seen, and a resumed run reads it back rather
//! than whatever the file says now.
//!
//! New snapshots are encrypted files under `private-workflows/<id>@v<version>.json`, one for each
//! immutable thing. The write is exclusive (a temp file hard-linked into place), so two processes
//! seeing the same new version race harmlessly: the first definition written is the one kept. Old
//! plaintext `workflows/` records remain readable without silently rewriting existing data.

use async_trait::async_trait;
use orrery_base::Result;

use crate::pending::WorkflowDefinition;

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
