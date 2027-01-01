//! Driving a run: `run`, the single-writer lease it is driven under, and what is left once its
//! interpreter stops.

use std::cell::{Cell, RefCell};
use std::collections::{HashSet, VecDeque};
use std::rc::Rc;

use orrery_admission::admission_execution::prepare_admission_execution;
use orrery_base::{ErrorCode, InFlight, JsonObject, OrreryError, Promise, Result, caught, describe_error, json, spawn};
use orrery_core::events::is_terminal;
use orrery_core::is_terminal_status;
use orrery_core::workflow::workflow_revision;
use orrery_model::recovery::{effect_abandoned, needs_effect_review};
use orrery_model::{DryRun, RunState};
use orrery_run::generation::GenerationMaterial;
use orrery_run::live_input::ExecutionActivityReason;
use orrery_run::model::WorkflowDefinition;
use orrery_run::orchestrator::{CancelGuard, run_lease_resource};
use orrery_run::run_context::{RunContext, RunContextDeps};
use orrery_store::{
    HeldLease, KeepLeaseOptions, Lease, LeaseRequest, describe_lease, keep_lease, lapsed, owns_lease, unavailable,
};

use super::Orchestrator;
use super::definitions::root_id;
use super::halt::Awaited;
use super::state::run_not_found;

/// The run an interpreter is attached to, once its context is loaded.
pub(super) type Attached = Rc<RefCell<Option<Rc<RunContext>>>>;

/// The run's lease while it is driven here.
pub(super) struct AttachedLease {
    pub keeper: HeldLease,
    /// The lease was taken away, whether or not there was a context to stop yet.
    pub lost: Rc<Cell<bool>>,
}

impl Orchestrator {
    /// `runAttachment`: drive ordinary runs or first-attach admitted roots. Repeated inflight and
    /// terminal calls are safe; an admitted root with a prior start requires an explicit resume or
    /// continuation, which is `recovery`.
    pub(super) fn attach(&self, run_id: &str, recovery: bool) -> Promise<Result<RunState>> {
        if let Some(inflight) = self.running.borrow().get(run_id) {
            return inflight.clone();
        }
        let (own, id) = (self.own(), run_id.to_owned());
        let drive = async move { own.drive(&id, recovery).await };
        let reserved = self.assert_not_halted().and_then(|()| self.reserve(run_id, drive));
        reserved.unwrap_or_else(|refused| Promise::resolved(Err(refused)))
    }

    /// Have `drive` drive the run as its own task. The run is reserved in `running` before this
    /// returns, and until `drive` is done. Who waits for it is refused before that if it halts.
    pub(super) fn reserve(
        &self,
        run_id: &str,
        drive: impl Future<Output = Result<RunState>> + 'static,
    ) -> Result<Promise<Result<RunState>>> {
        let activity = match self.runtime_activity.get() {
            Some(activity) => Some(activity.enter(ExecutionActivityReason::Execution, false)?),
            None => None,
        };
        let (driven, resolver) = Promise::with_resolver();
        self.running.borrow_mut().insert(run_id.to_owned(), driven.clone());
        let (own, run_id) = (self.own(), run_id.to_owned());
        let awaited = Awaited {
            waiting: resolver,
            _activity: activity,
            _in_flight: InFlight::new(),
        };
        self.awaited.borrow_mut().insert(run_id.clone(), awaited);
        spawn(async move {
            let state = caught(drive).await;
            own.running.borrow_mut().remove(&run_id);
            own.live.borrow_mut().shift_remove(&run_id);
            let awaited = own.awaited.borrow_mut().shift_remove(&run_id);
            if let Some(Awaited { waiting, .. }) = awaited {
                waiting.resolve(state);
            }
        });
        Ok(driven)
    }

    async fn drive(&self, run_id: &str, recovery: bool) -> Result<RunState> {
        // Driving a run re-attaches to every unfinished run below it. Refuse before any of them is
        // touched, rather than letting one refuse mid-way and fail the container step waiting on it.
        self.assert_driver(run_id).await?;
        self.assert_effects_reviewed(run_id).await?;
        self.execute_leased(run_id, recovery).await?;
        self.finish_drive(run_id).await
    }

    /// What an attachment answers once its interpreter has stopped.
    pub(super) async fn finish_drive(&self, run_id: &str) -> Result<RunState> {
        let projected = self.retire_stopped_context(run_id).await?;
        if is_terminal(&projected) {
            self.terminal_states.keep(run_id, projected.clone());
        }
        Ok(projected)
    }

    /// Refuse what [`refuse_run`](Self::refuse_run) refuses.
    pub(super) fn assert_not_refused(
        &self,
        definition: &WorkflowDefinition,
        generation: Option<&GenerationMaterial>,
    ) -> Result<()> {
        let refused = self.refuse_run.get().and_then(|refuse| refuse(definition, generation));
        refused.map_or(Ok(()), Err)
    }

    /// Refuse a run this orchestrator must not drive (#183), before anything else is touched.
    async fn assert_driver(&self, run_id: &str) -> Result<()> {
        match self.creation_of(run_id).await? {
            Some(created) => assert_dry_run_matches(run_id, created.dry_run.as_ref(), self.dry_run.as_ref()),
            None => Ok(()),
        }
    }

    /// Every unfinished run from `root_id` down that nobody else is driving: none may hold an
    /// interrupted step nobody reviewed. Read-only; the interpreter checks again under the lease.
    async fn assert_effects_reviewed(&self, root_id: &str) -> Result<()> {
        let mut queue = VecDeque::from([root_id.to_owned()]);
        let mut seen = HashSet::new();
        while let Some(id) = queue.pop_front() {
            if !seen.insert(id.clone()) {
                continue;
            }
            // A run another interpreter is driving right now is that interpreter's: its open step is
            // in flight, not interrupted, and taking the lease refuses this attach on its own.
            let lease = self.stores.leases.get(&run_lease_resource(&id)).await?;
            if lease.is_some_and(|lease| lease.holder != self.lease_holder && !lapsed(&lease, self.clock.now())) {
                continue;
            }
            let state = self.state_of(&id).await?;
            if is_terminal(&state) {
                continue;
            }
            assert_last_step_reviewed(&state)?;
            queue.extend(state.steps.into_values().flat_map(|step| step.child_run_ids));
        }
        Ok(())
    }

    /// Retire a stopped interpreter's context, and close a run that was cancelled while that
    /// interpreter was already on its way out (#1545). Its projection is what the attachment answers.
    ///
    /// `cancel` aborts a live run's context and returns: the interpreter reads the abort and ends the
    /// run cancelled. But the context stayed live after the interpreter's last abort check, through
    /// parking at a gate (`run.paused` written, sessions closed, the lease released) and until the
    /// attachment settled. A cancel in that window was answered as done and read by nobody, and the
    /// run stayed parked. So the context leaves `live` here, in the same turn as the abort is read,
    /// before anything is awaited: from then on a cancel takes the parked-run path itself. An abort
    /// that arrived before that is carried out the same way, under the lease.
    async fn retire_stopped_context(&self, run_id: &str) -> Result<RunState> {
        let stopped = self.live.borrow_mut().shift_remove(run_id);
        let Some(rc) = stopped else {
            return self.state_of(run_id).await;
        };
        let reason = rc.abort.signal().reason();
        let unread = reason.filter(|_| !rc.lease_lost.get() && !is_terminal(&rc.state.borrow()));
        let Some(reason) = unread else {
            return Ok(rc.public_state());
        };
        // The winning cancel's own check already ran before its abort; only its correlation goes on.
        let actor = rc.cancel_actor.borrow().clone();
        let command_id = rc.cancel_command_id.borrow().clone();
        let guard = command_id.map(|command_id| CancelGuard {
            command_id: Some(command_id),
            before_cancel: None,
        });
        // Not `cancelling`: that would wait for this attachment, which is waiting here.
        let reason = reason.to_js_string();
        let closed = self
            .cancel_now(run_id, Some(&reason), actor.as_ref(), guard.as_ref())
            .await;
        if let Err(error) = closed {
            // Taken by another interpreter in between: it is that one's run to close now.
            let message = "could not close a run cancelled while it was parking";
            rc.logger().warn(message, json!({ "error": describe_error(&error) }));
        }
        self.state_of(run_id).await
    }

    pub(super) async fn load_context(&self, run_id: &str) -> Result<Rc<RunContext>> {
        if let Some(live) = self.live_run(run_id) {
            return Ok(live);
        }
        let created = self.creation_of(run_id).await?;
        let created = created.ok_or_else(|| run_not_found(run_id))?;
        assert_dry_run_matches(run_id, created.dry_run.as_ref(), self.dry_run.as_ref())?;
        let (workflow_id, version) = (&created.workflow_id, &created.workflow_version);
        if created.workflow_stored
            && (created.provenance.is_some() || self.stores.execution.get_inputs(run_id).await?.is_some())
            && self
                .stores
                .workflows
                .get(root_id(workflow_id), version)
                .await?
                .is_none()
        {
            let message = "protected execution requires its original stored workflow snapshot";
            return Err(OrreryError::new(ErrorCode::WorkflowVersionNotFound, message));
        }
        let definition = self
            .recorded_definition(workflow_id, version, created.workflow_stored)
            .await?;
        let own = self.own();
        let deps = RunContextDeps {
            stores: self.stores.clone(),
            clock: self.clock.clone(),
            logger: self
                .logger
                .child(JsonObject::from_iter([("runId".to_owned(), json!(run_id))])),
            load_state: Rc::new(move |id| {
                let own = own.clone();
                Box::pin(async move { own.execution_state(&id).await })
            }),
            work_items: Rc::new(self.plan.clone()),
        };
        let rc = RunContext::load(run_id, definition.clone(), deps).await?;
        if let Some(provenance) = &created.provenance {
            let generations = self.generations.get().ok_or_else(unavailable)?;
            let generation = generations.restore(&provenance.config_generation).await?;
            if workflow_revision(&definition) != provenance.workflow.revision {
                return Err(unavailable());
            }
            rc.generation.replace(Some(generation));
        }
        rc.halted.set(self.halted.get().is_some());
        self.live.borrow_mut().insert(run_id.to_owned(), rc.clone());
        // A cancel that stands is heard before the run goes on (#2665), however short the run is.
        if self.halted.get().is_none() {
            self.begin_standing_cancels(run_id);
        }
        let waiting = self.awaiting_context.borrow().get(run_id).cloned();
        for told in waiting.unwrap_or_default() {
            told.resolve(());
        }
        Ok(rc)
    }

    /// Take the run's single-writer lease, drive it, give the lease back. Everything that *writes* to
    /// a run's log happens inside here; reading and reducing it does not, because a reader cannot
    /// corrupt anyone's story.
    async fn execute_leased(&self, run_id: &str, recovery: bool) -> Result<()> {
        // The summary comes first because it is cheap - it never replays the step events - and it
        // answers both questions that have to be answered before the log is reduced: what to write on
        // the lease, and whether this run is finished. A finished run is not driven at all, so it
        // needs no lease and must never be left holding one.
        let summary = self.summary_of(run_id).await?;
        if is_terminal_status(summary.status) {
            return Ok(());
        }
        // Then the lease, *before* `load_context` (#267): loading caches a RunContext in `live`, and
        // an interpreter that is about to be refused must leave nothing behind there for the next
        // attach - or for a `get_state` or `cancel` in this process - to reuse.
        let attached = Attached::default();
        let held = self.take_run_lease(run_id, &summary.workflow_id, &attached).await?;
        // The lease is given back whatever happens: kept, it would be renewed for as long as we live.
        let driven = caught(Box::pin(self.drive_leased(run_id, recovery, &held, &attached))).await;
        self.end_execution(run_id, &held).await.and(driven)
    }

    async fn drive_leased(
        &self,
        run_id: &str,
        recovery: bool,
        held: &AttachedLease,
        attached: &Attached,
    ) -> Result<()> {
        let rc = self.load_context(run_id).await?;
        attached.replace(Some(rc.clone()));
        rc.lease.replace(Some(held.keeper.lease()));
        // The window between taking the lease and having a context to stop is the one place `on_lost`
        // cannot act on (#267): it fires, finds no context, and returns. Reading the flag here closes
        // it - an interpreter whose lease went away while the log was being reduced must refuse, not
        // execute, because `execute` writes. `held` is the same answer from the keeper's side, and
        // either being false is enough.
        if held.lost.get() || !held.keeper.held() {
            // Mark the cached context too: a `cancel` in this process must not write to a log we no
            // longer own either, and `live` now has this context in it.
            rc.lease_lost.set(true);
            let message = format!(
                "the lease on run {run_id} was taken away while its log was being loaded here; this interpreter \
                 stopped without writing. The run is now whoever holds the lease's to drive."
            );
            return Err(OrreryError::new(ErrorCode::RunLeased, message).with_details(json!({ "runId": run_id })));
        }
        // Terminal again only if it finished between the summary and here; releasing is enough.
        if is_terminal(&rc.state.borrow()) {
            return Ok(());
        }
        // An interrupted step that may have acted is never attempted again on its own (#357). Refused
        // before anything is written, so the run stays as it was for an operator.
        assert_last_step_reviewed(&rc.state.borrow())?;
        self.assert_not_refused(&rc.definition, rc.generation.borrow().as_deref())?;
        rc.with_ownership(async || {
            if let Some(live) = self.live_input.get() {
                live.prepare_execution(run_id).await?;
            }
            self.validate_owned_workspace(&rc).await?;
            let runtime = self.admission_execution.get();
            prepare_admission_execution(&self.stores, &rc, runtime.as_deref(), recovery).await
        })
        .await?;
        self.execute(&rc).await
    }

    /// Claim the right to interpret `run_id`, and keep claiming it: an attached interpreter heartbeats
    /// for as long as it is attached, so a second one can tell "still working, mostly waiting on an
    /// agent" from "died an hour ago" without a human deciding. Losing the lease mid-run (only an
    /// operator can take a live one away) stops this interpreter where it stands, without a further
    /// write, rather than letting two interpreters append to one log.
    ///
    /// `attached` is read at heartbeat time because the lease is taken before the context exists; a
    /// lease lost in that window has nothing to stop yet, so it is remembered in `lost` instead and
    /// `drive_leased` reads it once there is a context.
    pub(super) async fn take_run_lease(&self, run_id: &str, note: &str, attached: &Attached) -> Result<AttachedLease> {
        let request = LeaseRequest {
            resource: run_lease_resource(run_id),
            holder: self.lease_holder.clone(),
            ttl_ms: Some(self.lease_ttl_ms),
            note: Some(note.to_owned()),
        };
        let lease = self.stores.leases.acquire(request).await?;
        if !owns_lease(&lease, &self.lease_holder) {
            let Lease {
                pid, host, renewed_at, ..
            } = &lease;
            let message = format!(
                "run {run_id} is already being interpreted by pid {pid} on {host} (last heartbeat {renewed_at}): \
                 wait for it, or take the lease with 'orrery leases break {run_id} --force'"
            );
            return Err(run_leased(run_id, message, &lease));
        }
        let lost = Rc::new(Cell::new(false));
        let on_lost = {
            let (lost, attached, logger) = (lost.clone(), attached.clone(), self.logger.clone());
            let (resource, run_id) = (lease.resource.clone(), run_id.to_owned());
            move || {
                lost.set(true);
                let rc = attached.borrow().clone();
                let logger = rc.as_ref().map_or_else(|| logger.clone(), |rc| rc.logger());
                logger.error(
                    "run lease lost; stopping this interpreter",
                    json!({ "resource": resource, "runId": run_id }),
                );
                let Some(rc) = rc else { return };
                // The flag, not the abort reason, is what tells the interpreter apart from an
                // operator's cancel: a cancel we own still writes `run.cancelled`, a lost lease
                // writes nothing.
                rc.lease_lost.set(true);
                rc.abort.abort(format!(
                    "lease on run {run_id} was taken away; another process may now be driving it"
                ));
            }
        };
        let options = KeepLeaseOptions {
            renew_ms: self.lease_renew_ms,
            on_lost: Some(Rc::new(on_lost)),
            clock: None,
        };
        let keeper = keep_lease(self.stores.leases.clone(), lease, options);
        self.lease_keepers.set(self.lease_keepers.get() + 1);
        Ok(AttachedLease { keeper, lost })
    }

    /// Give back what driving the run held.
    pub(super) async fn end_execution(&self, run_id: &str, held: &AttachedLease) -> Result<()> {
        if let Some(live) = self.live_input.get() {
            live.release_execution(run_id);
        }
        self.release_run_lease(held).await
    }

    async fn release_run_lease(&self, held: &AttachedLease) -> Result<()> {
        let released = held.keeper.release().await;
        // Bounded release may leave a renewal holding the mutation mutex. Retain its activity until
        // actual settlement without extending shutdown waits.
        let (own, settled) = (self.own(), held.keeper.renewal_settled());
        spawn(async move {
            settled.await;
            own.lease_keepers.set(own.lease_keepers.get() - 1);
        });
        released
    }

    /// The caller holds the execution lease's mutation fence, before consuming attachment evidence.
    pub(super) async fn validate_owned_workspace(&self, rc: &RunContext) -> Result<()> {
        let workspace = rc.workspace();
        if workspace.root_provisioning.is_none() {
            return Ok(());
        }
        let generation = rc.generation.borrow().clone();
        self.provider_for(generation.as_ref())?.validate(&workspace).await
    }
}

/// `RUN_LEASED`, with who holds the run.
pub(super) fn run_leased(run_id: &str, message: String, lease: &Lease) -> OrreryError {
    let mut details = JsonObject::from_iter([("runId".to_owned(), json!(run_id))]);
    details.extend(describe_lease(lease));
    OrreryError::new(ErrorCode::RunLeased, message).with_details(details)
}

/// A dry run is driven only by a dry-run orchestrator, and that orchestrator drives nothing else
/// (#183): resuming a simulated run on the ordinary one would hand its fixture artifacts to real
/// agents, and the reverse would simulate a real run's remaining steps.
fn assert_dry_run_matches(run_id: &str, recorded: Option<&DryRun>, driver: Option<&DryRun>) -> Result<()> {
    let message = match (recorded, driver) {
        (Some(_), None) => format!("run {run_id} is a dry run; only its dry run can drive it"),
        (None, Some(_)) => format!("run {run_id} is not a dry run; a dry run drives only simulated runs"),
        _ => return Ok(()),
    };
    Err(OrreryError::new(ErrorCode::RunState, message).with_details(json!({ "runId": run_id })))
}

/// Refuse to re-attempt a run's last step when it may have acted and nobody has reviewed it, or an
/// operator abandoned it (#357). An abandon decision is a denial on its own: it holds even when the
/// cancellation that should follow it never landed.
pub(super) fn assert_last_step_reviewed(state: &RunState) -> Result<()> {
    let Some(last) = state.step_order.last().and_then(|id| state.steps.get(id)) else {
        return Ok(());
    };
    let (run_id, step_id, node_id) = (&state.run.id, &last.id, &last.node_id);
    let (code, message) = if effect_abandoned(last) {
        let message = format!(
            "step '{node_id}' ({step_id}) of run {run_id} was abandoned after side-effect review and must not run \
             again. Record the same review again to finish ending the run ('orrery recovery review {run_id} \
             {step_id} --abandon'), or start a new run."
        );
        (ErrorCode::EffectAbandoned, message)
    } else if needs_effect_review(last) {
        let message = format!(
            "step '{node_id}' ({step_id}) of run {run_id} started and never finished, and it may have changed the \
             workspace or external systems. Check what it did, then mark it to run again or abandon the run \
             ('orrery recovery review {run_id} {step_id} --run-again|--abandon')."
        );
        (ErrorCode::EffectReviewRequired, message)
    } else {
        return Ok(());
    };
    let details = json!({ "runId": run_id, "stepRunId": step_id, "nodeId": node_id });
    Err(OrreryError::new(code, message).with_details(details))
}
