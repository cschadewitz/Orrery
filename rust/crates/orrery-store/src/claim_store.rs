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

use async_trait::async_trait;
use orrery_base::{Result, Work};

use crate::pending::WorkItemClaim;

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
    let _ = (claim, run_id, branch);
    todo!("STORE: owns_claim")
}
