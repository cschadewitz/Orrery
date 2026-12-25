//! Which run owns which work item.

use orrery_base::{ErrorCode, LocalBoxFuture, OrreryError, Result, json};
use orrery_core::events::{is_terminal, reduce_run};
use orrery_core::ids::IdPrefix;
use orrery_js::string::locale_compare;
use orrery_model::{RunCancelled, RunCompleted, RunStatus, StepStatus, WorkItemStatus};
use orrery_plan::recover_released_work_item;
use orrery_run::orchestrator::{HeldClaim, run_lease_resource};
use orrery_store::{LeaseRequest, owns_lease, with_ownership};

use super::cancel::child_run_ids;
use super::{Orchestrator, given};

impl Orchestrator {
    /// `listClaims`: who owns which work item, each with the status of the run holding it, `None` when
    /// that run's log is gone, e.g. the store was rolled back under a claim. Optionally only the claims
    /// one run holds.
    pub(super) async fn held_claims(&self, run_id: Option<&str>) -> Result<Vec<HeldClaim>> {
        let mut claims = self.stores.claims.list().await?;
        if let Some(run_id) = run_id.filter(|run_id| !run_id.is_empty()) {
            claims.retain(|claim| claim.run_id == run_id);
        }
        claims.sort_by(|a, b| {
            locale_compare(&a.at, &b.at).then_with(|| locale_compare(&a.work_item_id, &b.work_item_id))
        });
        let mut out = Vec::new();
        for claim in claims {
            let owner = self.owner_status(&claim.run_id).await?;
            out.push(HeldClaim { claim, owner });
        }
        Ok(out)
    }

    async fn owner_status(&self, run_id: &str) -> Result<Option<String>> {
        match self.summary_of(run_id).await {
            Ok(summary) => Ok(Some(summary.status.as_str().to_owned())),
            Err(error) if error.is(ErrorCode::RunNotFound) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// `releaseClaim`: take a work item away from the run that claimed it, so another dispatcher may
    /// launch it. A claim is never released on its own - a finished run keeps its items so they are not
    /// dispatched twice, and a claim outlives the process that took it - so this is the operator's act,
    /// for a run that is dead: it is refused while the owner could still resume (running, paused or
    /// waiting) unless `force`, which is what a paused-and-abandoned run needs.
    pub(super) async fn claim_released(&self, work_item_id: &str, force: bool) -> Result<HeldClaim> {
        let Some(claim) = self.stores.claims.get(work_item_id).await? else {
            let message = format!("work item {work_item_id} is not claimed");
            let details = json!({ "workItemId": work_item_id });
            return Err(OrreryError::new(ErrorCode::ClaimNotFound, message).with_details(details));
        };
        let owner = self.owner_status(&claim.run_id).await?;
        let dead = matches!(owner.as_deref(), None | Some("completed" | "failed" | "cancelled"));
        let status = owner.as_deref().unwrap_or("missing");
        if !dead && !force {
            let run_id = &claim.run_id;
            let message = format!(
                "work item {work_item_id} is claimed by run {run_id}, which is {status}, not finished: resume or \
                 cancel that run, or release with force"
            );
            let details = json!({ "workItemId": work_item_id, "runId": run_id, "status": status });
            return Err(OrreryError::new(ErrorCode::RunState, message).with_details(details));
        }
        // Cancel stale child execution before taking the claim mutex: execution takes lease -> claim, so
        // the inverse order would deadlock a concurrent dispatcher.
        let mut retry_cancelled_run_id = None;
        if dead
            && let Some(item) = self.stores.work_items.get(work_item_id).await?
            && item.status == WorkItemStatus::InProgress
            && let Some(run_id) = given(&item.run_id)
            && self.cancel_abandoned_child(run_id, &claim.run_id).await?
        {
            retry_cancelled_run_id = Some(run_id.to_owned());
        }
        // Compare-and-delete against the incumbent we inspected: a claim another run took in the
        // meantime survives.
        let recover = async || -> Result<()> {
            let item = self.stores.work_items.get(work_item_id).await?;
            let child = match item.as_ref().and_then(|item| given(&item.run_id)) {
                Some(run_id) => match self.stores.events.read(run_id).await {
                    Ok(events) if events.is_empty() => None,
                    Ok(events) => Some(reduce_run(&events)?.run),
                    Err(error) if error.is(ErrorCode::RunNotFound) => None,
                    Err(error) => return Err(error),
                },
                None => None,
            };
            let now = self.clock.iso_now();
            let retry = retry_cancelled_run_id.as_deref();
            let changes = recover_released_work_item(&self.stores, work_item_id, child.as_ref(), &now, retry).await?;
            self.plan.on_work_items_projected(&changes, Some(&claim.run_id)).await;
            Ok(())
        };
        self.stores
            .claims
            .release(work_item_id, &claim.run_id, Some(Box::new(|| Box::pin(recover()))))
            .await?;
        self.logger.info(
            "work item claim released",
            json!({
                "workItemId": work_item_id,
                "runId": claim.run_id,
                "branch": claim.branch,
                "owner": status,
                "forced": !dead,
            }),
        );
        Ok(HeldClaim { claim, owner })
    }

    /// Close only unowned, unparked abandoned execution, checking state under its lease.
    fn cancel_abandoned_child<'a>(
        &'a self,
        run_id: &'a str,
        parent_run_id: &'a str,
    ) -> LocalBoxFuture<'a, Result<bool>> {
        Box::pin(async move {
            let abandoned = |run: &orrery_model::Run| {
                run.parent_run_id.as_deref() == Some(parent_run_id)
                    && matches!(run.status, RunStatus::Running | RunStatus::Created)
            };
            let events = self.stores.events.read(run_id).await?;
            if events.is_empty() || !abandoned(&reduce_run(&events)?.run) {
                return Ok(false);
            }
            let holder = self.new_id(IdPrefix::Orchestrator);
            let request = LeaseRequest {
                resource: run_lease_resource(run_id),
                holder: holder.clone(),
                ttl_ms: None,
                note: Some("recover abandoned claim".to_owned()),
            };
            let lease = self.stores.leases.acquire(request).await?;
            if !owns_lease(&lease, &holder) {
                return Ok(false);
            }
            let closed = with_ownership(&*self.stores.leases, &lease, async || {
                let state = reduce_run(&self.stores.events.read(run_id).await?)?;
                if !abandoned(&state.run) {
                    return Ok(false);
                }
                let last = state.step_order.last().and_then(|id| state.steps.get(id));
                let done = last.filter(|step| step.status == StepStatus::Completed);
                if let Some(result) = done.and_then(|step| step.result.as_ref())
                    && let Some(outcome) = result.outcome
                {
                    let message = result.message.clone().filter(|message| !message.is_empty());
                    self.append(run_id, RunCompleted { outcome, message }).await?;
                    // Recover the terminal outcome; it is not work to redispatch.
                    return Ok(false);
                }
                // A live or parked descendant still owns work: do not redispatch its ancestor.
                for child in child_run_ids(&state) {
                    let events = self.stores.events.read(&child).await?;
                    if !events.is_empty()
                        && !is_terminal(&reduce_run(&events)?)
                        && !self.cancel_abandoned_child(&child, run_id).await?
                    {
                        return Ok(false);
                    }
                }
                let cancelled = RunCancelled {
                    reason: Some("abandoned work-item claim released for redispatch".to_owned()),
                    ..RunCancelled::default()
                };
                self.close_run(run_id, &state, cancelled).await?;
                Ok(true)
            })
            .await;
            self.stores.leases.release(&lease).await.and(closed)
        })
    }
}
