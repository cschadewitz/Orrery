//! What an operator does with a run that stopped: resume it, review what a step may have done, put
//! files back, or start again from a checkpoint.

use std::rc::Rc;
use std::time::Duration;

use orrery_admission::checkpoint_attempt::{CheckpointSeedOptions, checkpoint_seed, resume_blocked};
use orrery_admission::checkpoint_attempts::{
    checkpoint_attempts, checkpoint_reservation_retired, checkpoint_retired_key,
};
use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Result, json};
use orrery_contracts::agents::AuthorizeSecretUse;
use orrery_core::events::{is_terminal, reduce_run};
use orrery_core::ids::IdPrefix;
use orrery_core::is_terminal_status;
use orrery_model::recovery::{file_restore_refusal, needs_effect_review};
use orrery_model::{EffectReviewDecision, FileRestore, RunCancelled, RunState, RunStatus, StepEffectReviewed};
use orrery_run::orchestrator::{
    CheckpointAttemptOptions, RestoreFilesOptions, RestoredFiles, ReviewOptions, StartCheckpoint, StartRunOptions,
    checkpoint_attempt_key, run_lease_resource,
};
use orrery_store::{LeaseRequest, owns_lease, unavailable, with_ownership};

use super::attach::run_leased;
use super::cancel::child_run_ids;
use super::{Orchestrator, given};
use crate::file_restore::{StepFileRestoreOptions, restore_step_files};

/// How long `resume` waits for a parent that is just parking to let go of its run: 5 s in all (#2599).
const PARKING_PARENT_TRIES: u32 = 50;
const PARKING_PARENT_DELAY: Duration = Duration::from_millis(100);

/// The child runs that a parked run is parked on, as it saw them when it parked (#2599).
pub(super) fn parked_children(state: &RunState) -> Vec<String> {
    let last = state.step_order.last().and_then(|id| state.steps.get(id));
    let last = last.filter(|_| state.run.status == RunStatus::Paused);
    let children = last.into_iter().flat_map(|step| &step.children);
    let parked = children.filter(|child| child.status == Some(RunStatus::Paused));
    parked.map(|child| child.run_id.clone()).collect()
}

fn run_state(message: String, details: Json) -> OrreryError {
    OrreryError::new(ErrorCode::RunState, message).with_details(details)
}

impl Orchestrator {
    /// `resume`: continue a parked run together with the ancestors parked on it: parents pause when a
    /// child pauses, so the topmost paused ancestor is re-driven and re-attaches to its children on the
    /// way down.
    pub(super) async fn resumed(&self, run_id: &str) -> Result<RunState> {
        resume_blocked(&self.stores, run_id).await?;
        let mut id = run_id.to_owned();
        while let Some(parent) = given(&self.execution_state(&id).await?.run.parent_run_id) {
            if self.execution_state(parent).await?.run.status != RunStatus::Paused {
                break;
            }
            id = parent.to_owned();
        }
        let state = self.attach(&id, true).await?;
        if is_terminal(&state) {
            return self.resumed_above(state).await;
        }
        Ok(state)
    }

    /// `resumeAbove`: go on from a run that ended after it was driven on its own (#2599). Its parent was
    /// still working when it was resumed, and may have parked on it since: whichever of the two wrote
    /// last sees the other, here or where the parent parks. A parent on its way out still holds its
    /// attachment or its lease for a moment, so this tries again until the parent has moved on.
    async fn resumed_above(&self, ended: RunState) -> Result<RunState> {
        let mut child = ended.clone();
        let mut result = ended;
        let mut tries = 0;
        while tries < PARKING_PARENT_TRIES {
            let Some(parent) = given(&child.run.parent_run_id) else {
                break;
            };
            // Whether it is parked on child runs of which one has ended since.
            let parked = parked_children(&self.execution_state(parent).await?);
            if !self.has_ended(parked).await? {
                break;
            }
            if tries > 0 {
                tokio::time::sleep(PARKING_PARENT_DELAY).await;
            }
            tries += 1;
            match self.attach(parent, true).await {
                Ok(state) => result = state,
                Err(error) if error.is(ErrorCode::RunLeased) => continue,
                Err(error) => return Err(error),
            }
            if is_terminal(&result) {
                child = result.clone();
                tries = 0;
            }
        }
        Ok(result)
    }

    /// Whether one of these runs has ended.
    pub(super) async fn has_ended(&self, run_ids: Vec<String>) -> Result<bool> {
        for id in run_ids {
            if is_terminal_status(self.summary_of(&id).await?.status) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Fails while this process drives the run.
    fn assert_stopped(&self, run_id: &str, then: &str) -> Result<()> {
        if !self.running.borrow().contains_key(run_id) && !self.live.borrow().contains_key(run_id) {
            return Ok(());
        }
        let message = format!("run {run_id} is being driven in this process{then}");
        Err(OrreryError::new(ErrorCode::RunLeased, message).with_details(json!({ "runId": run_id })))
    }

    /// `reviewEffect`: record an operator's review of a step attempt that may have acted and never
    /// reported an outcome (#357). `run-again` lets resume attempt the step again; `abandon` ends the
    /// run there, cancelled, and nothing runs the step again. The same review again is a no-op, so a
    /// retried request is safe; a different decision, or a step that needs no review (it settled, parked
    /// on purpose, or was never uncertain) is refused rather than recorded.
    pub(super) async fn effect_reviewed(
        &self,
        run_id: &str,
        step_run_id: &str,
        decision: EffectReviewDecision,
        options: ReviewOptions,
    ) -> Result<RunState> {
        self.assert_stopped(run_id, "; review it once it stops")?;
        let reason = "abandoned after side-effect review";
        let children = self
            .under_run_lease(run_id, "effect review", "review it once that stops", async || {
                let state = reduce_run(&self.stores.events.read(run_id).await?)?;
                self.record_review(run_id, &state, step_run_id, decision, &options)
                    .await?;
                // The same review again records nothing new; an abandon that did not finish ending the
                // run (a crash after the decision) finishes it here.
                if decision != EffectReviewDecision::Abandon || is_terminal(&state) {
                    return Ok(Vec::new());
                }
                // End the run under the same ownership that recorded the decision, so no other
                // interpreter can attach in between.
                let cancelled = RunCancelled {
                    reason: Some(reason.to_owned()),
                    actor: options.actor.clone(),
                    command_id: None,
                };
                self.close_run(run_id, &state, cancelled).await?;
                Ok(child_run_ids(&state))
            })
            .await?;
        // The children it was waiting on, each under its own lease, as cancel does. A crash here leaves
        // them for the same review again, or an ordinary cancel, to close.
        for child in children {
            self.cancelling(&child, Some(reason.to_owned()), options.actor.clone(), None)
                .await?;
        }
        self.state_of(run_id).await
    }

    async fn record_review(
        &self,
        run_id: &str,
        state: &RunState,
        step_run_id: &str,
        decision: EffectReviewDecision,
        options: &ReviewOptions,
    ) -> Result<()> {
        let step = known_step(state, run_id, step_run_id)?;
        if let Some(recorded) = step.effect_review.as_ref().map(|review| review.decision) {
            if recorded == decision {
                return Ok(());
            }
            let message = format!("step run {step_run_id} was already reviewed: {}", recorded.as_str());
            let details = json!({ "runId": run_id, "stepRunId": step_run_id, "decision": recorded });
            return Err(run_state(message, details));
        }
        if !needs_effect_review(step) {
            let status = step.status;
            let it = if step.parked {
                "paused on purpose".to_owned()
            } else {
                format!("is {}", status.as_str())
            };
            let message = format!("step run {step_run_id} needs no effect review: it {it}");
            let details = json!({ "runId": run_id, "stepRunId": step_run_id, "status": status });
            return Err(run_state(message, details));
        }
        if decision == EffectReviewDecision::Abandon && is_terminal(state) {
            let message = format!("run {run_id} has already ended; there is nothing to abandon");
            return Err(run_state(message, json!({ "runId": run_id })));
        }
        // From this append on, the abandon decision alone refuses every execution entry, even if the
        // cancellation that follows never lands.
        let mut reviewed = StepEffectReviewed::new(step_run_id.to_owned(), decision);
        reviewed.note = options.note.clone().filter(|note| !note.is_empty());
        reviewed.actor.clone_from(&options.actor);
        self.append(run_id, reviewed).await
    }

    /// `restoreFiles`: restore the files Claude's edit tools changed in an interrupted step to the
    /// step's file checkpoint (#1139): an operator's explicit action, separate from the effect review,
    /// under the run's lease. Refused (`RUN_STATE`) unless `file_restore_refusal` allows it; a restore
    /// that finds a file changed since Claude's last edit of it restores nothing and records nothing.
    pub(super) async fn files_restored(
        &self,
        run_id: &str,
        step_run_id: &str,
        options: RestoreFilesOptions,
    ) -> Result<RestoredFiles> {
        self.assert_stopped(run_id, "; restore files once it stops")?;
        let restore = self
            .under_run_lease(run_id, "file restore", "restore files once that stops", async || {
                self.restore_owned(run_id, step_run_id, options).await
            })
            .await?;
        Ok(RestoredFiles {
            state: self.state_of(run_id).await?,
            restore,
        })
    }

    async fn restore_owned(
        &self,
        run_id: &str,
        step_run_id: &str,
        options: RestoreFilesOptions,
    ) -> Result<FileRestore> {
        let events = self.stores.events.read(run_id).await?;
        let state = reduce_run(&events)?;
        let step = known_step(&state, run_id, step_run_id)?;
        if let Some(refusal) = file_restore_refusal(&state, step) {
            let mut details = json!({ "runId": run_id, "stepRunId": step_run_id });
            if let Some(restore) = &step.files_restore {
                details["filesRestore"] = json!(restore.state());
            }
            return Err(run_state(format!("step run {step_run_id}: {refusal}"), details));
        }
        let authorize_secret_use = self.secret_use.get().map(|check| {
            let run_id = run_id.to_owned();
            Rc::new(move |uses| check(run_id.clone(), uses)) as AuthorizeSecretUse
        });
        let (own, id) = (self.own(), run_id.to_owned());
        let about = [("runId", run_id), ("stepRunId", step_run_id)];
        let about = about.map(|(name, id)| (name.to_owned(), json!(id)));
        restore_step_files(StepFileRestoreOptions {
            events: &events,
            step,
            agents: self.agents.clone(),
            session_factory: self.session_factory.get(),
            authorize_secret_use,
            actor: options.actor,
            exclusive: options.exclusive,
            append: Rc::new(move |event| {
                let (own, id) = (own.clone(), id.clone());
                Box::pin(async move { own.append(&id, event).await })
            }),
            logger: self.logger.child(JsonObject::from_iter(about)),
            clock: self.clock.clone(),
        })
        .await
    }

    /// `startCheckpointAttempt`: create (not drive) a checkpoint attempt of a failed run (#357): a new
    /// top-level run on the source's pinned workflow and recorded configuration, with its launch inputs
    /// and workspace, that reuses the steps up to the checkpoint and routes on from it. Refused with
    /// `RECOVERY_BLOCKED` and the preview's reasons when the checkpoint is not usable. Taken under the
    /// source's lease, and one attempt per source at a time: attempts share its workspace.
    pub(super) async fn checkpoint_attempt(&self, options: CheckpointAttemptOptions) -> Result<String> {
        let source = &options.run_id;
        // A dry run's steps and artifacts are fixtures (#183): nothing real may start from them.
        if self
            .creation_of(source)
            .await?
            .is_some_and(|created| created.dry_run.is_some())
        {
            let message = format!("run {source} is a dry run and cannot be recovered");
            return Err(run_state(message, json!({ "runId": source })));
        }
        self.assert_stopped(source, "")?;
        let holder = self.new_id(IdPrefix::Orchestrator);
        let refusal = ": recover it once that stops";
        self.under_checkpoint_lease(source, &holder, "checkpoint attempt", refusal, async || {
            self.checkpoint_attempt_owned(&options, &holder).await
        })
        .await
    }

    async fn checkpoint_attempt_owned(&self, options: &CheckpointAttemptOptions, holder: &str) -> Result<String> {
        let source_id = &options.run_id;
        let execution = &*self.stores.execution;
        let attempts = checkpoint_attempts(execution, source_id).await?;
        let prior = attempts.last().map(|attempt| &attempt.run_id);
        let own = options.admission_run_id.is_some() && prior == options.admission_run_id.as_ref();
        if let Some(admitted) = &options.admission_run_id
            && checkpoint_reservation_retired(execution, admitted).await?
        {
            let message = format!("checkpoint attempt {admitted} was retired before it was created");
            return Err(run_state(message, attempt_details(source_id, admitted)));
        }
        if let Some(prior) = prior.filter(|_| !own) {
            if self.stores.events.last_seq(prior).await?.is_some() {
                if !is_terminal_status(self.summary_of(prior).await?.status) {
                    let message = format!(
                        "checkpoint attempt {prior} of run {source_id} has not finished; recover from it, or wait"
                    );
                    return Err(run_state(message, attempt_details(source_id, prior)));
                }
            } else if !checkpoint_reservation_retired(execution, prior).await? {
                // Reserved but never created (interrupted): its admission may still create it, so it
                // keeps the workspace until that admission completes or the reservation is retired.
                let message = format!(
                    "checkpoint attempt {prior} of run {source_id} was reserved and not created; reconcile its \
                     admission, or retire it with 'orrery recovery retire {source_id} {prior}'"
                );
                return Err(run_state(message, attempt_details(source_id, prior)));
            }
        }
        let taken = checkpoint_seed(
            &self.stores,
            source_id,
            CheckpointSeedOptions {
                checkpoint: options.checkpoint.clone(),
                principal_id: options.actor.as_ref().map(|actor| actor.principal_id.clone()),
                lease_holder: Some(holder.to_owned()),
                new_step_id: &|| self.new_id(IdPrefix::StepRun),
            },
        )
        .await?;
        let (seed, source) = (taken.seed, taken.source.run);
        let created = self.creation_of(source_id).await?.ok_or_else(unavailable)?;
        let inputs = execution.get_inputs(source_id).await?;
        if created.execution_inputs_stored && inputs.is_none() {
            return Err(unavailable());
        }
        let generation = match &source.provenance {
            Some(provenance) => {
                let generations = self.generations.get().ok_or_else(unavailable)?;
                Some(generations.restore(&provenance.config_generation).await?)
            }
            None => None,
        };
        let run_id = options.admission_run_id.clone();
        let run_id = run_id.unwrap_or_else(|| self.new_id(IdPrefix::Run));
        // Named before the run exists, so a crash in between still keeps a second attempt out. An
        // admission recovering its own reserved attempt finds it already named.
        if !own {
            let n = u32::try_from(attempts.len() + 1).unwrap_or(u32::MAX);
            let attempt = json!({
                "runId": run_id,
                "sourceRunId": source_id,
                "checkpointStepRunId": seed.step_run_id,
            });
            execution
                .put_generation(&checkpoint_attempt_key(source_id, n), attempt)
                .await?;
        }
        let vars = inputs.as_ref().map_or(created.vars, |inputs| inputs.vars.clone());
        let start = StartRunOptions {
            actor: options.actor.clone(),
            workflow_id: Some(source.workflow_id),
            workflow_version: Some(source.workflow_version),
            expected_workflow_revision: source.provenance.map(|provenance| provenance.workflow.revision),
            vars: Some(vars.into_iter().collect()),
            workspace: Some(source.workspace),
            request_id: source.request_id.filter(|id| !id.is_empty()),
            work_item_id: source.work_item_id.filter(|id| !id.is_empty()),
            overrides: source.overrides,
            eval_trial: source.eval_trial,
            one_off: source.one_off,
            admission_run_id: options.admission_run_id.clone().filter(|id| !id.is_empty()),
            direct_admission_id: options.direct_admission_id.clone().filter(|id| !id.is_empty()),
            checkpoint: Some(StartCheckpoint { run_id, seed, inputs }),
            ..StartRunOptions::default()
        };
        self.create_run(start, generation).await
    }

    /// `retireCheckpointReservation`: retire a checkpoint attempt that was reserved and never created
    /// (an interruption between the two), so another attempt of its source may start (#357). Only the
    /// source's latest reservation, and only while it has no log; afterwards its admission can never
    /// create it.
    pub(super) async fn retire_reservation(&self, source: &str, attempt: &str) -> Result<()> {
        let holder = self.new_id(IdPrefix::Orchestrator);
        let note = "retire checkpoint reservation";
        self.under_checkpoint_lease(source, &holder, note, "", async || {
            let execution = &*self.stores.execution;
            let refused = |message: String| Err(run_state(message, attempt_details(source, attempt)));
            let attempts = checkpoint_attempts(execution, source).await?;
            if attempts.last().is_none_or(|latest| latest.run_id != attempt) {
                return refused(format!(
                    "{attempt} is not the latest checkpoint attempt of run {source}"
                ));
            }
            if self.stores.events.last_seq(attempt).await?.is_some() {
                return refused(format!(
                    "checkpoint attempt {attempt} was created; it is a run, not a reservation"
                ));
            }
            // Private inputs without run.created: creation may have begun. Ambiguous, not a
            // reservation.
            if execution.get_inputs(attempt).await?.is_some() {
                return refused(format!(
                    "checkpoint attempt {attempt} has execution inputs and no log: its creation may have begun, \
                     so it cannot be retired; reconcile its admission"
                ));
            }
            if !checkpoint_reservation_retired(execution, attempt).await? {
                let retired = json!({ "sourceRunId": source });
                execution
                    .put_generation(&checkpoint_retired_key(attempt), retired)
                    .await?;
            }
            Ok(())
        })
        .await
    }

    /// `under_run_lease` of a checkpoint's source: a lease that cannot be given back does not undo what
    /// was done under it.
    async fn under_checkpoint_lease<T>(
        &self,
        source: &str,
        holder: &str,
        note: &str,
        refusal: &str,
        work: impl AsyncFnOnce() -> Result<T>,
    ) -> Result<T> {
        let request = LeaseRequest {
            resource: run_lease_resource(source),
            holder: holder.to_owned(),
            ttl_ms: Some(self.lease_ttl_ms),
            note: Some(note.to_owned()),
        };
        let lease = self.stores.leases.acquire(request).await?;
        if !owns_lease(&lease, holder) {
            let (pid, host) = (lease.pid, &lease.host);
            let message = format!("run {source} is being interpreted by pid {pid} on {host}{refusal}");
            return Err(run_leased(source, message, &lease));
        }
        let done = with_ownership(&*self.stores.leases, &lease, work).await;
        let _ = self.stores.leases.release(&lease).await;
        done
    }
}

fn attempt_details(source: &str, attempt: &str) -> Json {
    json!({ "runId": source, "attemptRunId": attempt })
}

fn known_step<'a>(state: &'a RunState, run_id: &str, step_run_id: &str) -> Result<&'a orrery_model::StepRun> {
    state.steps.get(step_run_id).ok_or_else(|| {
        let message = format!("run {run_id} has no step run {step_run_id}");
        run_state(message, json!({ "runId": run_id, "stepRunId": step_run_id }))
    })
}
