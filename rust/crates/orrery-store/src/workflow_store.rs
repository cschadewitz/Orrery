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
use indexmap::{IndexMap, IndexSet};
use orrery_base::{ErrorCode, OrreryError, Result, finish, node_path};
use orrery_js::string::locale_compare;
use orrery_js::{buffer, json as js, uri};
use orrery_model::WorkflowDefinition;
use orrery_sys::protected_file::{read_private_json, write_private_json};
use orrery_sys::{SysResultExt as _, fs};

use crate::schemas::parse;

/// Where a store switched to SQLite keeps its plain snapshots: `sqlite/legacy-fence.ts` (#339).
pub const SQLITE_LEGACY_WORKFLOWS_DIR: &str = "workflows.sqlite";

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

#[derive(Clone)]
pub struct FileWorkflowVersionStore {
    store_dir: Rc<str>,
    private_dir: Rc<str>,
}

impl FileWorkflowVersionStore {
    pub fn new(store_dir: &str) -> Self {
        FileWorkflowVersionStore {
            store_dir: store_dir.into(),
            private_dir: node_path::join(&[store_dir, "private-workflows"]).into(),
        }
    }

    /// Plain snapshots written before 0.7: `workflows/`, or `workflows.sqlite/` in a store switched
    /// to SQLite, whose `workflows` is a marker that keeps released Orrery versions out (#339).
    async fn legacy_dir(&self) -> Result<String> {
        let relocated = node_path::join(&[&self.store_dir, SQLITE_LEGACY_WORKFLOWS_DIR]);
        let found = fs::lstat(&relocated).await.unless("ENOENT")?;
        Ok(match found {
            Some(stat) if stat.is_directory() => relocated,
            _ => node_path::join(&[&self.store_dir, "workflows"]),
        })
    }

    async fn find(&self, id: &str, version: &str) -> Result<Option<WorkflowDefinition>> {
        let invalid = |message: &str| OrreryError::new(ErrorCode::WorkflowInvalid, message);
        let name = file_name(id, version);
        if let Some(raw) = read_private_json(&self.private_dir, &name).await? {
            let def = parse(raw).map_err(|_| invalid("protected workflow snapshot is invalid"))?;
            return Ok(Some(def));
        }
        let legacy = node_path::join(&[&self.legacy_dir().await?, &name]);
        let Some(raw) = fs::read_file(&legacy).await.unless("ENOENT")? else {
            return Ok(None);
        };
        let raw = js::parse(&buffer::to_utf8(&raw)).map_err(OrreryError::foreign);
        let def = raw.and_then(parse);
        Ok(Some(def.map_err(|_| invalid("stored workflow snapshot is invalid"))?))
    }
}

/// `<id>@v<version>.json`; both parts are URI-encoded so a free-text version cannot leave the
/// directory.
fn file_name(id: &str, version: &str) -> String {
    format!("{}@v{}.json", uri::encode_component(id), uri::encode_component(version))
}

#[async_trait(?Send)]
impl WorkflowVersionStore for FileWorkflowVersionStore {
    async fn get(&self, id: &str, version: &str) -> Result<Option<WorkflowDefinition>> {
        self.find(id, version).await
    }

    /// One protected location for every new snapshot keeps typed/untyped first-write races
    /// write-once too. Existing legacy snapshots retain their original lookup precedence.
    async fn put(&self, def: &WorkflowDefinition) -> Result<bool> {
        let (store, def) = (self.clone(), def.clone());
        finish(async move {
            if store.find(&def.id, &def.version).await?.is_some() {
                return Ok(false);
            }
            write_private_json(&store.private_dir, &file_name(&def.id, &def.version), &def).await
        })
        .await
    }

    async fn versions(&self, id: &str) -> Result<Vec<String>> {
        let listing = async |dir: &str| fs::readdir(dir).await.unless("ENOENT");
        let mut names = IndexSet::<String>::new();
        names.extend(listing(&self.legacy_dir().await?).await?.unwrap_or_default());
        names.extend(listing(&self.private_dir).await?.unwrap_or_default());
        let prefix = format!("{}@v", uri::encode_component(id));
        let versions = names
            .iter()
            .filter_map(|name| name.strip_prefix(&prefix)?.strip_suffix(".json"))
            .map(|own| uri::decode_component(own).ok_or_else(|| OrreryError::plain("URI malformed")));
        let mut versions = versions.collect::<Result<Vec<_>>>()?;
        versions.sort_by(|a, b| locale_compare(a, b));
        Ok(versions)
    }
}
