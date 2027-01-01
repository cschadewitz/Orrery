//! Ending a run on someone's word, wherever it stands.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{ErrorCode, LocalBoxFuture, OrreryError, Promise, Resolver, Result, describe_error, json};
use orrery_core::events::{is_terminal, reduce_run};
use orrery_core::ids::IdPrefix;
use orrery_model::{MutationActor, RunCancelled, RunState, StepCancelled, StepRun, StepStatus};
use orrery_run::model::EventDraft;
use orrery_run::orchestrator::{CancelGuard, run_lease_resource};
use orrery_run::run_context::RunContext;
use orrery_store::{LeaseRequest, execution_events, owns_lease, with_ownership};
use tokio::time::timeout;

use super::Orchestrator;
use super::attach::run_leased;

/// How long a cancel waits for a run that this process holds only for now (#2665).
const HELD_FOR_NOW: Duration = Duration::from_secs(10);

/// A cancel that has not ended, and what it does to a context its run gets meanwhile.
pub(super) struct StandingCancel {
    reason: Option<String>,
    actor: Option<MutationActor>,
    command_id: Option<String>,
    /// The run that was told, once it was about to be driven, and the cancel of it.
    begun: RefCell<Option<(Rc<RunContext>, Promise<Result<()>>)>>,
}

/// An entry under a key of a list in a map, for as long as this lives.
struct Listed<'a, T> {
    lists: &'a RefCell<HashMap<String, Vec<Rc<T>>>>,
    key: &'a str,
    entry: Rc<T>,
}

impl<'a, T> Listed<'a, T> {
    fn new(lists: &'a RefCell<HashMap<String, Vec<Rc<T>>>>, key: &'a str, entry: T) -> Self {
        let entry = Rc::new(entry);
        let mut all = lists.borrow_mut();
        all.entry(key.to_owned()).or_default().push(entry.clone());
        drop(all);
        Listed { lists, key, entry }
    }
}

impl<T> Drop for Listed<'_, T> {
    fn drop(&mut self) {
        let mut all = self.lists.borrow_mut();
        let Some(list) = all.get_mut(self.key) else {
            return;
        };
        list.retain(|entry| !Rc::ptr_eq(entry, &self.entry));
        if list.is_empty() {
            all.remove(self.key);
        }
    }
}

/// A cancel that is closing a run nobody drives here, for as long as this lives.
struct Closing<'a> {
    own: &'a Orchestrator,
    holder: &'a str,
    closed: Resolver<()>,
}

impl<'a> Closing<'a> {
    fn new(own: &'a Orchestrator, holder: &'a str) -> Self {
        let (promise, closed) = Promise::with_resolver();
        own.closing.borrow_mut().insert(holder.to_owned(), promise);
        Closing { own, holder, closed }
    }
}

impl Drop for Closing<'_> {
    fn drop(&mut self) {
        self.own.closing.borrow_mut().remove(self.holder);
        self.closed.resolve(());
    }
}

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

    /// Cancel a child run of `parent`, for as long as it is attaching here (#2665). The child is told
    /// before this returns, if it is driven here.
    pub(super) fn cancelling_child(
        &self,
        parent: &Rc<RunContext>,
        child_id: &str,
        reason: String,
        actor: Option<MutationActor>,
    ) -> Promise<()> {
        let (own, parent, child) = (self.own(), parent.clone(), child_id.to_owned());
        Promise::start(async move {
            let again = async {
                loop {
                    let cancelled = own.cancel_run(&child, Some(&reason), actor.as_ref(), None).await;
                    match cancelled {
                        // An attachment that hangs may still get on, and nobody would cancel the child then.
                        Err(error) if own.attaches_still(&child, &error) => {}
                        ended => return ended,
                    }
                }
            };
            let standing = own.cancel_standing(&child, Some(&reason), actor.as_ref(), None, again);
            if let Err(error) = standing.await {
                // Driven by another process, or this one is stopping: the child is not ours to close.
                let line = json!({ "child": child, "error": describe_error(&error) });
                parent.logger().warn("could not cancel a child run", line);
            }
        })
    }

    /// End a run, wherever it stands. One that is just starting here, or that another cancel here is
    /// closing, has no context to abort and a lease that is taken for a moment (#2665): wait that out and
    /// cancel again, or it would run on. A run driven elsewhere is refused at once.
    async fn cancel_run(
        &self,
        run_id: &str,
        reason: Option<&str>,
        actor: Option<&MutationActor>,
        guard: Option<&CancelGuard>,
    ) -> Result<()> {
        let work = self.cancel_once_free(run_id, reason, actor, guard);
        // Nothing may be told to the run before the caller's own check has passed.
        if guard.is_some_and(|guard| guard.before_cancel.is_some()) {
            return work.await;
        }
        let command_id = guard.and_then(|guard| guard.command_id.clone());
        self.cancel_standing(run_id, reason, actor, command_id, work).await
    }

    /// Have a cancel of a run stand for as long as `work` takes: a context the run gets in that time is
    /// aborted by `begin_driving` before the run goes on, whatever `work` is waiting for just then.
    async fn cancel_standing(
        &self,
        run_id: &str,
        reason: Option<&str>,
        actor: Option<&MutationActor>,
        command_id: Option<String>,
        work: impl Future<Output = Result<()>>,
    ) -> Result<()> {
        let standing = StandingCancel {
            reason: reason.map(str::to_owned),
            actor: actor.cloned(),
            command_id,
            begun: RefCell::default(),
        };
        let listed = Listed::new(&self.standing_cancels, run_id, standing);
        let worked = work.await;
        let begun = listed.entry.begun.take();
        drop(listed);
        match begun {
            // Refused too late to matter if the run has been told, unless it is no longer ours to end.
            Some((rc, begun)) if worked.is_ok() || !rc.lease_lost.get() => begun.await,
            _ => worked,
        }
    }

    /// The run is driven from here on. Abort it for every cancel of it that stands (#2665), however short
    /// the run is. Only here, with nothing awaited before the run goes on: an attachment that is refused
    /// or has lost its lease before it gets this far writes no `run.cancelled`, so its cancel must go on.
    pub(super) fn begin_driving(&self, rc: &Rc<RunContext>) {
        rc.driven.set(true);
        if self.halted.get().is_some() {
            return;
        }
        let all = self.standing_cancels.borrow().get(&rc.id).cloned();
        for standing in all.unwrap_or_default() {
            let (own, run_id, cancel) = (self.own(), rc.id.clone(), standing.clone());
            let begun = Promise::start(async move {
                let guard = CancelGuard {
                    command_id: cancel.command_id.clone(),
                    ..CancelGuard::default()
                };
                own.cancel_now(&run_id, cancel.reason.as_deref(), cancel.actor.as_ref(), Some(&guard))
                    .await
            });
            standing.begun.replace(Some((rc.clone(), begun)));
        }
        let waiting = self.awaiting_context.borrow().get(&rc.id).cloned();
        for told in waiting.unwrap_or_default() {
            told.resolve(());
        }
    }

    /// The context of a run that is driven here, and whose lease was not taken away.
    fn driven_here(&self, run_id: &str) -> Option<Rc<RunContext>> {
        self.live_run(run_id)
            .filter(|rc| rc.driven.get() && !rc.lease_lost.get())
    }

    async fn cancel_once_free(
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
            if self.driven_here(run_id).is_none() && !self.held_for_now(run_id, detail("holder")).await? {
                return Err(refused);
            }
            if self.halted.get().is_some() {
                return Err(refused);
            }
        }
    }

    fn attaches_still(&self, run_id: &str, refused: &OrreryError) -> bool {
        let details = refused.details();
        let holder = details.as_ref().and_then(|details| details.get("holder")?.as_str());
        let held = refused.is(ErrorCode::RunLeased) && self.attachment_holding(run_id, holder).is_some();
        held && self.halted.get().is_none()
    }

    /// The attachment here whose lease, of `holder`, refused a cancel of a run. Not one whose lease
    /// somebody else has by now.
    fn attachment_holding(&self, run_id: &str, holder: Option<&str>) -> Option<Promise<Result<RunState>>> {
        let lost = self.live_run(run_id).is_some_and(|rc| rc.lease_lost.get());
        if lost && holder != Some(self.lease_holder.as_str()) {
            return None;
        }
        self.running.borrow().get(run_id).cloned()
    }

    /// Wait for the lease that refused a cancel of a run, if this process holds it only for now: it is
    /// attaching to the run, or another cancel here is closing it. False when that took too long, or
    /// when it is held elsewhere and was not given back since.
    async fn held_for_now(&self, run_id: &str, holder: Option<&str>) -> Result<bool> {
        if let Some(attachment) = self.attachment_holding(run_id, holder) {
            let (loaded, told) = Promise::with_resolver();
            let _listed = Listed::new(&self.awaiting_context, run_id, told);
            let settled = async {
                tokio::select! {
                    () = loaded => {}
                    _ = attachment => {}
                }
            };
            return Ok(timeout(HELD_FOR_NOW, settled).await.is_ok());
        }
        // By who holds the lease, never by its note: that may be the name of a workflow.
        let closing = holder.and_then(|holder| self.closing.borrow().get(holder).cloned());
        if let Some(closing) = closing {
            return Ok(timeout(HELD_FOR_NOW, closing).await.is_ok());
        }
        let now = self.stores.leases.get(&run_lease_resource(run_id)).await?;
        Ok(now.as_ref().map(|lease| lease.holder.as_str()) != holder)
    }

    pub(super) fn cancel_now<'a>(
        &'a self,
        run_id: &'a str,
        reason: Option<&'a str>,
        actor: Option<&'a MutationActor>,
        guard: Option<&'a CancelGuard>,
    ) -> LocalBoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let Some(rc) = self.driven_here(run_id) else {
                return self.cancel_parked(run_id, reason, actor, guard).await;
            };
            // The abort controller keeps the first reason; retain the same winning actor as well.
            if rc.abort.signal().aborted() {
                return Ok(());
            }
            if let Some(before_cancel) = guard.and_then(|guard| guard.before_cancel.as_ref()) {
                before_cancel().await?;
                // The context may have moved on while the check was awaited: start again from it.
                let same = self.driven_here(run_id).is_some_and(|now| Rc::ptr_eq(&now, &rc));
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
        let holder = self.new_id(IdPrefix::Orchestrator);
        // Before the lease is asked for, so whoever it refuses finds it.
        let _closing = Closing::new(self, &holder);
        self.under_lease_of(&holder, run_id, "cancel", &refusal, async || {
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
        self.under_lease_of(&holder, run_id, note, refusal, change).await
    }

    async fn under_lease_of<T>(
        &self,
        holder: &str,
        run_id: &str,
        note: &str,
        refusal: &str,
        change: impl AsyncFnOnce() -> Result<T>,
    ) -> Result<T> {
        let request = LeaseRequest {
            resource: run_lease_resource(run_id),
            holder: holder.to_owned(),
            ttl_ms: Some(self.lease_ttl_ms),
            note: Some(note.to_owned()),
        };
        let lease = self.stores.leases.acquire(request).await?;
        if !owns_lease(&lease, holder) {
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
