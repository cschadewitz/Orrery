//! Ending a run on someone's word, wherever it stands.

use std::time::Duration;

use orrery_base::{ErrorCode, LocalBoxFuture, Promise, Result};
use orrery_core::events::{is_terminal, reduce_run};
use orrery_core::ids::IdPrefix;
use orrery_model::{MutationActor, RunCancelled, RunState, StepCancelled, StepRun, StepStatus};
use orrery_run::model::EventDraft;
use orrery_run::orchestrator::{CancelGuard, run_lease_resource};
use orrery_run::run_context::RunContext;
use orrery_store::{LeaseRequest, execution_events, owns_lease, with_ownership};

use super::Orchestrator;
use super::attach::run_leased;

/// How long a cancel leaves a run to another cancel before it asks again (#2665).
const CANCEL_RETRY: Duration = Duration::from_millis(25);
/// The note on the lease a cancel takes, by which another cancel knows it is given back soon.
const CANCEL_LEASE_NOTE: &str = "cancel";

/// Steps that have been scheduled but not yet settled (scheduled, running or waiting).
pub(super) fn open_steps(state: &RunState) -> Vec<&StepRun> {
    let steps = state.step_order.iter().filter_map(|id| state.steps.get(id));
    let open = |step: &&StepRun| {
        matches!(
            step.status,
            StepStatus::Scheduled | StepStatus::Running | StepStatus::Waiting
        )
    };
    steps.filter(open).collect()
}

/// `step.cancelled` for each step that is still open.
pub(super) fn open_steps_cancelled(state: &RunState) -> Vec<StepCancelled> {
    let steps = open_steps(state).into_iter();
    steps
        .map(|step| StepCancelled {
            step_run_id: step.id.clone(),
        })
        .collect()
}

pub(super) fn child_run_ids(state: &RunState) -> Vec<String> {
    let steps = state.steps.values();
    steps.flat_map(|step| step.child_run_ids.iter().cloned()).collect()
}

/// The `n`th child of the `at`th step of a run that is driven here, as the log has them now.
fn child_of(rc: &RunContext, at: usize, n: usize) -> Option<String> {
    let state = rc.state.borrow();
    let (_, step) = state.steps.get_index(at)?;
    step.child_run_ids.get(n).cloned()
}

impl Orchestrator {
    /// `cancel(runId, …)` without an `await`: a run that is driven here is told before this returns,
    /// and so is every run below it. The rest goes on whether or not anyone waits.
    pub(super) fn cancelling(
        &self,
        run_id: &str,
        reason: Option<String>,
        actor: Option<MutationActor>,
        guard: Option<CancelGuard>,
    ) -> Promise<Result<()>> {
        let (own, run_id) = (self.own(), run_id.to_owned());
        Promise::start(async move {
            own.cancel_run(&run_id, reason.as_deref(), actor.as_ref(), guard.as_ref())
                .await
        })
    }

    /// End a run, wherever it stands. One that is just starting here, or that another cancel is closing,
    /// has no context to abort and a lease that is somebody's for a moment (#2665): wait that out and
    /// cancel again, or it would run on. A run driven elsewhere is refused at once.
    async fn cancel_run(
        &self,
        run_id: &str,
        reason: Option<&str>,
        actor: Option<&MutationActor>,
        guard: Option<&CancelGuard>,
    ) -> Result<()> {
        loop {
            let Err(refused) = self.cancel_now(run_id, reason, actor, guard).await else {
                return Ok(());
            };
            let details = refused.details();
            let detail = |name: &str| details.as_ref().and_then(|details| details.get(name)?.as_str());
            if !refused.is(ErrorCode::RunLeased) || detail("runId") != Some(run_id) {
                return Err(refused);
            }
            let changed = self.live_run(run_id).is_some() || self.changed_hands(run_id, detail("note")).await;
            if !changed || self.halted.get().is_some() {
                return Err(refused);
            }
        }
    }

    /// Wait for the lease that refused a cancel of a run, if it is held only for a moment. An attachment
    /// here has a context soon, or is over. A cancel gives its lease back, and never renews it, so even
    /// one that hangs is taken over.
    async fn changed_hands(&self, run_id: &str, note: Option<&str>) -> bool {
        let attachment = self.running.borrow().get(run_id).cloned();
        if let Some(attachment) = attachment {
            // Told at once, not by asking now and then: a short run would be over before the next look.
            let loaded = {
                let mut awaiting = self.awaiting_context.borrow_mut();
                let (loaded, _) = awaiting.entry(run_id.to_owned()).or_insert_with(Promise::with_resolver);
                loaded.clone()
            };
            tokio::select! {
                () = loaded => {}
                _ = attachment => {}
            }
            self.context_awaited(run_id);
            return true;
        }
        if note != Some(CANCEL_LEASE_NOTE) {
            return false;
        }
        tokio::time::sleep(CANCEL_RETRY).await;
        true
    }

    /// Let the cancels that wait for a run's context look again. Whether there were any.
    pub(super) fn context_awaited(&self, run_id: &str) -> bool {
        let waiting = self.awaiting_context.borrow_mut().remove(run_id);
        waiting.map(|(_, told)| told.resolve(())).is_some()
    }

    pub(super) fn cancel_now<'a>(
        &'a self,
        run_id: &'a str,
        reason: Option<&'a str>,
        actor: Option<&'a MutationActor>,
        guard: Option<&'a CancelGuard>,
    ) -> LocalBoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let Some(rc) = self.live_run(run_id) else {
                return self.cancel_parked(run_id, reason, actor, guard).await;
            };
            // The abort controller keeps the first reason; retain the same winning actor as well.
            if rc.abort.signal().aborted() {
                return Ok(());
            }
            if let Some(before_cancel) = guard.and_then(|guard| guard.before_cancel.as_ref()) {
                before_cancel().await?;
                // The context may have moved on while the check was awaited: start again from it.
                let same = self.live_run(run_id).is_some_and(|now| std::rc::Rc::ptr_eq(&now, &rc));
                if !same || rc.abort.signal().aborted() {
                    return self.cancel_now(run_id, reason, actor, guard).await;
                }
            }
            rc.cancel_actor.replace(actor.cloned());
            rc.cancel_command_id
                .replace(guard.and_then(|guard| guard.command_id.clone()));
            rc.abort.abort(reason.unwrap_or("cancelled"));
            let steps = rc.state.borrow().steps.len();
            for at in 0..steps {
                let mut n = 0;
                // One that is added meanwhile is cancelled too.
                while let Some(child) = child_of(&rc, at, n) {
                    self.cancel_run(&child, reason, actor, None).await?;
                    n += 1;
                }
            }
            Ok(())
        })
    }

    /// Cancel a run nobody drives here.
    async fn cancel_parked(
        &self,
        run_id: &str,
        reason: Option<&str>,
        actor: Option<&MutationActor>,
        guard: Option<&CancelGuard>,
    ) -> Result<()> {
        let state = self.state_of(run_id).await?;
        if is_terminal(&state) {
            return Ok(());
        }
        // A parked run tree: cancel the children it is waiting on, then close its own open step. The
        // children go first, so each is guarded as this run is.
        let before_cancel = guard.and_then(|guard| guard.before_cancel.clone());
        let child_guard = before_cancel.map(|before_cancel| CancelGuard {
            before_cancel: Some(before_cancel),
            command_id: None,
        });
        for child in child_run_ids(&state) {
            self.cancel_run(&child, reason, actor, child_guard.as_ref()).await?;
        }
        // Closing a run we are not driving is still writing to its log, so it goes through the same
        // lease: cancelling a run another process is interpreting has to be refused there, not raced
        // into the log (that process would keep appending afterwards).
        let refusal = format!("cancel it there, or take the lease with 'orrery leases break {run_id} --force'");
        self.under_run_lease(run_id, CANCEL_LEASE_NOTE, &refusal, async || {
            let events = self.stores.events.read(run_id).await?;
            let fresh = reduce_run(&execution_events(events, &*self.stores.execution).await?)?;
            if is_terminal(&fresh) {
                return Ok(());
            }
            // The caller's last word under the run's lease, before anything of this run is written.
            if let Some(before_cancel) = guard.and_then(|guard| guard.before_cancel.as_ref()) {
                before_cancel().await?;
            }
            let cancelled = RunCancelled {
                reason: reason.filter(|reason| !reason.is_empty()).map(str::to_owned),
                actor: actor.cloned(),
                command_id: guard
                    .and_then(|guard| guard.command_id.clone())
                    .filter(|id| !id.is_empty()),
            };
            self.close_run(run_id, &fresh, cancelled).await
        })
        .await
    }

    /// Write that every open step of a run ended, and the run with them. The caller holds its lease.
    pub(super) async fn close_run(&self, run_id: &str, state: &RunState, cancelled: RunCancelled) -> Result<()> {
        for step in open_steps_cancelled(state) {
            self.append(run_id, step).await?;
        }
        self.append(run_id, cancelled).await
    }

    /// Append to the log of a run nobody drives here. The caller holds its lease.
    pub(super) async fn append(&self, run_id: &str, event: impl Into<EventDraft>) -> Result<()> {
        self.stores.events.append(event.into().for_run(run_id)).await?;
        Ok(())
    }

    /// Hold a run's lease for one operator's change to its log, then give it back. Each change has a
    /// holder of its own, including concurrent calls on this instance. `refusal` ends the message
    /// when an interpreter holds the run.
    pub(super) async fn under_run_lease<T>(
        &self,
        run_id: &str,
        note: &str,
        refusal: &str,
        change: impl AsyncFnOnce() -> Result<T>,
    ) -> Result<T> {
        let holder = self.new_id(IdPrefix::Orchestrator);
        let request = LeaseRequest {
            resource: run_lease_resource(run_id),
            holder: holder.clone(),
            ttl_ms: Some(self.lease_ttl_ms),
            note: Some(note.to_owned()),
        };
        let lease = self.stores.leases.acquire(request).await?;
        if !owns_lease(&lease, &holder) {
            let message = format!(
                "run {run_id} is being interpreted by pid {} on {}: {refusal}",
                lease.pid, lease.host
            );
            return Err(run_leased(run_id, message, &lease));
        }
        let changed = with_ownership(&*self.stores.leases, &lease, change).await;
        self.stores.leases.release(&lease).await.and(changed)
    }
}
