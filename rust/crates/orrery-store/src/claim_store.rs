//! `ClaimStore`: who owns a work item.
//!
//! A work item's status is a projection of one run's event log, which says nothing about *other*
//! runs: two fan-outs over the same items would each compute their ready set, each spawn a child
//! run for the same item, and leave two workspaces and two agent sessions racing to write one
//! result. The log cannot arbitrate that, because the two runs have separate logs.
//!
//! So launching a work item goes through a claim: an atomic compare-and-set outside the logs, taken
//! before the child run is spawned. Exactly one branch of one run can hold it.
//!
//! A claim is held by `(runId, branch)`, not by the step: a re-attempted or resumed step is the same
//! owner and re-claims its own items, so replay stays idempotent. Claims are deliberately *not*
//! released when the child run finishes, since a finished item must not be dispatched twice either,
//! and a claim outlives the process that took it. Taking an item away from a run that died is
//! therefore an explicit act (`release`), not something a competing dispatcher decides on its own.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{OrreryError, Result, Work, finish, node_path};
use orrery_js::{json as js, uri};
use orrery_sys::file_lock::{FileLockOptions, HeldLock, with_file_lock};
use orrery_sys::{SysResultExt as _, fs};

use crate::files::{ignore_missing, scratch_name};
use crate::generated::WorkItemClaim;
use crate::queue::Queues;
use crate::schemas::parse;

#[async_trait(?Send)]
pub trait ClaimStore {
    /// Claim `claim.workItemId`, atomically. Returns the claim that now holds the item: the one
    /// passed in when it was free (or already held by the same `(runId, branch)`), the incumbent
    /// otherwise. Callers compare owners with [`owns_claim`] rather than catching an error: losing
    /// a claim is a normal outcome, not a fault.
    async fn claim(&self, claim: WorkItemClaim) -> Result<WorkItemClaim>;
    async fn get(&self, work_item_id: &str) -> Result<Option<WorkItemClaim>>;
    /// Every claim currently held, in no particular order.
    async fn list(&self) -> Result<Vec<WorkItemClaim>>;
    /// Drop the claim on `work_item_id`, but only while `run_id` still holds it. `before_release`
    /// runs under the claim's lock, once the claim is known to be that run's.
    async fn release(&self, work_item_id: &str, run_id: &str, before_release: Option<Work<'_>>) -> Result<()>;
}

/// True when `claim` is held by this run's branch, i.e. the caller may launch the item.
pub fn owns_claim(claim: &WorkItemClaim, run_id: &str, branch: &str) -> bool {
    claim.run_id == run_id && claim.branch == branch
}

#[derive(Clone, Default)]
pub struct InMemoryClaimStore {
    claims: Rc<RefCell<IndexMap<String, WorkItemClaim>>>,
    changes: Rc<Queues>,
}

impl InMemoryClaimStore {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait(?Send)]
impl ClaimStore for InMemoryClaimStore {
    async fn claim(&self, claim: WorkItemClaim) -> Result<WorkItemClaim> {
        self.changes
            .run("", async {
                let mut claims = self.claims.borrow_mut();
                Ok(claims.entry(claim.work_item_id.clone()).or_insert(claim).clone())
            })
            .await
    }

    async fn get(&self, work_item_id: &str) -> Result<Option<WorkItemClaim>> {
        Ok(self.claims.borrow().get(work_item_id).cloned())
    }

    async fn list(&self) -> Result<Vec<WorkItemClaim>> {
        Ok(self.claims.borrow().values().cloned().collect())
    }

    async fn release(&self, work_item_id: &str, run_id: &str, before_release: Option<Work<'_>>) -> Result<()> {
        let held = || {
            self.claims
                .borrow()
                .get(work_item_id)
                .is_some_and(|claim| claim.run_id == run_id)
        };
        self.changes
            .run("", async {
                if !held() {
                    return Ok(());
                }
                if let Some(before_release) = before_release {
                    before_release().await?;
                }
                self.claims.borrow_mut().shift_remove(work_item_id);
                Ok(())
            })
            .await
    }
}

/// One file per claim under `<dir>/claims/`. Creating that file is the compare-and-set: the kernel
/// lets exactly one linker win, so the guarantee holds across processes and not just across the
/// tasks of one orchestrator. Nothing is cached: a claim another process took a millisecond ago has
/// to be visible here.
#[derive(Clone)]
pub struct FileClaimStore {
    /// `<dir>/claims`
    dir: Rc<str>,
}

impl FileClaimStore {
    pub fn new(dir: &str) -> Self {
        FileClaimStore {
            dir: node_path::join(&[dir, "claims"]).into(),
        }
    }

    /// Work item ids are opaque strings from a workflow expression; encode them so one can never
    /// escape the directory.
    fn file(&self, work_item_id: &str) -> String {
        node_path::join(&[&self.dir, &format!("{}.json", uri::encode_component(work_item_id))])
    }

    async fn locked<T>(&self, file: &str, work: impl AsyncFnOnce() -> Result<T>) -> Result<T> {
        fs::mkdir_all(&*self.dir).await?;
        let options = FileLockOptions::default();
        with_file_lock(format!("{file}.lock"), &options, async |_: &HeldLock| work().await).await
    }

    async fn claim_locked(&self, claim: WorkItemClaim) -> Result<WorkItemClaim> {
        let file = self.file(&claim.work_item_id);
        // Write the claim under a private name first and *link* it into place: linking is the atomic
        // create, and a reader can only ever see the finished file, never a half-written one.
        let scratch = scratch_name(&file)?;
        fs::write_file(&scratch, js::stringify_indent(&claim, 2)).await?;
        let elected = async {
            loop {
                if fs::link(&scratch, &file).await.unless("EEXIST")?.is_some() {
                    return Ok(claim);
                }
                // Released between the failed link and the read: the item is free again, so try once
                // more.
                if let Some(held) = read(&file).await? {
                    return Ok(held);
                }
            }
        }
        .await;
        let _ = fs::unlink(&scratch).await;
        elected
    }

    async fn release_locked(&self, work_item_id: &str, run_id: &str, before_release: Option<Work<'_>>) -> Result<()> {
        let file = self.file(work_item_id);
        self.locked(&file, async || {
            if read(&file).await?.is_none_or(|held| held.run_id != run_id) {
                return Ok(());
            }
            if let Some(before_release) = before_release {
                before_release().await?;
            }
            Ok(ignore_missing(fs::unlink(&file).await)?)
        })
        .await
    }
}

async fn read(file: &str) -> Result<Option<WorkItemClaim>> {
    match fs::read_text(file).await.unless("ENOENT")? {
        Some(text) => Ok(Some(parse(js::parse(&text).map_err(OrreryError::foreign)?)?)),
        None => Ok(None),
    }
}

#[async_trait(?Send)]
impl ClaimStore for FileClaimStore {
    async fn claim(&self, claim: WorkItemClaim) -> Result<WorkItemClaim> {
        let store = self.clone();
        finish(async move {
            let file = store.file(&claim.work_item_id);
            store.locked(&file, async || store.claim_locked(claim).await).await
        })
        .await
    }

    async fn get(&self, work_item_id: &str) -> Result<Option<WorkItemClaim>> {
        read(&self.file(work_item_id)).await
    }

    async fn list(&self) -> Result<Vec<WorkItemClaim>> {
        let names = fs::readdir(&*self.dir).await.unless("ENOENT")?.unwrap_or_default();
        let mut claims = Vec::new();
        // `.tmp` files are claims still being written (see `claim_locked`); a claim released between
        // the listing and the read is simply absent.
        for name in names.iter().filter(|name| name.ends_with(".json")) {
            claims.extend(read(&node_path::join(&[&self.dir, name])).await?);
        }
        Ok(claims)
    }

    async fn release(&self, work_item_id: &str, run_id: &str, before_release: Option<Work<'_>>) -> Result<()> {
        // What the caller lends cannot outlive it, so such a release ends with its caller: before the
        // claim is gone, the item is still that run's.
        if before_release.is_some() {
            return self.release_locked(work_item_id, run_id, before_release).await;
        }
        let (store, work_item_id, run_id) = (self.clone(), work_item_id.to_owned(), run_id.to_owned());
        finish(async move { store.release_locked(&work_item_id, &run_id, None).await }).await
    }
}
