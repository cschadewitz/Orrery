//! Going back to a run that stopped: `reviewEffect`, `startCheckpointAttempt` and
//! `retireCheckpointReservation`.

use orrery_admission::checkpoint_attempt::{CheckpointSeed, CheckpointSeedOptions, checkpoint_seed};
use orrery_admission::checkpoint_attempts::{
    checkpoint_attempts, checkpoint_reservation_retired, checkpoint_retired_key,
};
use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_core::events::{is_terminal, is_terminal_status, reduce_run};
use orrery_core::ids::{IdPrefix, new_id};
use orrery_model::recovery::needs_effect_review;
use orrery_model::{EffectReviewDecision, RunCancelled, RunState, StepCancelled, StepEffectReviewed};
use orrery_run::orchestrator::*;
use orrery_store::{Lease, unavailable, with_ownership};

use super::control::open_steps;
use super::{Runs, created_of};

const ABANDONED: &str = "abandoned after side-effect review";

fn run_state(message: String, run_id: &str, attempt: &str) -> OrreryError {
    OrreryError::new(ErrorCode::RunState, message).with_details(json!({ "runId": run_id, "attemptRunId": attempt }))
}

impl Runs {
    async fn source_lease(&self, run_id: &str) -> Result<Lease> {
        let (lease, ours) = self.mutation_lease(run_id).await?;
        if ours {
            return Ok(lease);
        }
        let message = format!("run {run_id} is being interpreted");
        Err(OrreryError::new(ErrorCode::RunLeased, message))
    }

    pub(super) async fn reviewed_effect(
        &self,
        run_id: &str,
        step_run_id: &str,
        decision: EffectReviewDecision,
        options: ReviewOptions,
    ) -> Result<RunState> {
        let lease = self.source_lease(run_id).await?;
        let leases = &*self.stores().leases;
        let actor = options.actor.clone();
        let review = with_ownership(leases, &lease, async || {
            self.review(run_id, step_run_id, decision, &options).await
        });
        let review = review.await;
        leases.release(&lease).await?;
        for child in review? {
            self.cancel(&child, Some(ABANDONED.to_owned()), actor.clone(), None)
                .await?;
        }
        self.get_state(run_id).await
    }

    /// The child runs that an abandoned run leaves.
    async fn review(
        &self,
        run_id: &str,
        step_run_id: &str,
        decision: EffectReviewDecision,
        options: &ReviewOptions,
    ) -> Result<Vec<String>> {
        let refuse = |message: String| {
            let details = json!({ "runId": run_id, "stepRunId": step_run_id });
            Err(OrreryError::new(ErrorCode::RunState, message).with_details(details))
        };
        let state = reduce_run(&self.stores().events.read(run_id).await?)?;
        let Some(step) = state.steps.get(step_run_id) else {
            return refuse(format!("run {run_id} has no step run {step_run_id}"));
        };
        let abandon = decision == EffectReviewDecision::Abandon;
        match step.effect_review.as_ref().map(|review| review.decision) {
            Some(recorded) if recorded != decision => {
                return refuse(format!("step run {step_run_id} was already reviewed: {recorded}"));
            }
            Some(_) => {}
            None if !needs_effect_review(step) => {
                return refuse(format!("step run {step_run_id} needs no effect review"));
            }
            None if abandon && is_terminal(&state) => {
                return refuse(format!("run {run_id} has already ended; there is nothing to abandon"));
            }
            None => {
                let reviewed = StepEffectReviewed {
                    note: options.note.clone(),
                    actor: options.actor.clone(),
                    ..StepEffectReviewed::new(step_run_id.to_owned(), decision)
                };
                self.append(run_id, reviewed).await?;
            }
        }
        if !abandon || is_terminal(&state) {
            return Ok(Vec::new());
        }
        for step_run_id in open_steps(&state) {
            self.append(run_id, StepCancelled { step_run_id }).await?;
        }
        let cancelled = RunCancelled {
            reason: Some(ABANDONED.to_owned()),
            actor: options.actor.clone(),
            command_id: None,
        };
        self.append(run_id, cancelled).await?;
        let steps = state.steps.into_values();
        Ok(steps.flat_map(|step| step.child_run_ids).collect())
    }

    pub(super) async fn checkpoint_attempt(&self, options: CheckpointAttemptOptions) -> Result<String> {
        let lease = self.source_lease(&options.run_id).await?;
        let leases = &*self.stores().leases;
        let created = with_ownership(leases, &lease, async || self.attempt(&options, &lease.holder).await).await;
        leases.release(&lease).await?;
        created
    }

    /// The attempt before this one, which must have ended or have been retired: attempts share the
    /// workspace of their source.
    async fn over(&self, source_run_id: &str, prior: &str) -> Result<()> {
        if self.stores().events.last_seq(prior).await?.is_some() {
            if is_terminal_status(self.get_summary(prior).await?.status) {
                return Ok(());
            }
            let message =
                format!("checkpoint attempt {prior} of run {source_run_id} has not finished; recover from it, or wait");
            return Err(run_state(message, source_run_id, prior));
        }
        if checkpoint_reservation_retired(&*self.stores().execution, prior).await? {
            return Ok(());
        }
        let message = format!(
            "checkpoint attempt {prior} of run {source_run_id} was reserved and not created; reconcile its admission, \
             or retire it with 'orrery recovery retire {source_run_id} {prior}'"
        );
        Err(run_state(message, source_run_id, prior))
    }

    async fn attempt(&self, options: &CheckpointAttemptOptions, holder: &str) -> Result<String> {
        let source_run_id = &options.run_id;
        let execution = &self.stores().execution;
        let attempts = checkpoint_attempts(&**execution, source_run_id).await?;
        let prior = attempts.last().map(|attempt| &attempt.run_id);
        let reserved = options.admission_run_id.as_ref();
        let own = reserved.is_some() && prior == reserved;
        if let Some(reserved) = reserved
            && checkpoint_reservation_retired(&**execution, reserved).await?
        {
            let message = format!("checkpoint attempt {reserved} was retired before it was created");
            return Err(run_state(message, source_run_id, reserved));
        }
        if let Some(prior) = prior.filter(|_| !own) {
            self.over(source_run_id, prior).await?;
        }
        let new_step_id = || new_id(IdPrefix::StepRun);
        let seeding = CheckpointSeedOptions {
            checkpoint: options.checkpoint.clone(),
            principal_id: options.actor.as_ref().map(|actor| actor.principal_id.clone()),
            lease_holder: Some(holder.to_owned()),
            new_step_id: &new_step_id,
        };
        let CheckpointSeed { seed, source, .. } = checkpoint_seed(self.stores(), source_run_id, seeding).await?;
        let first = self.first_event(source_run_id).await?;
        let first = first.as_ref().and_then(created_of).ok_or_else(unavailable)?;
        let inputs = execution.get_inputs(source_run_id).await?;
        if first.execution_inputs_stored && inputs.is_none() {
            return Err(unavailable());
        }
        let run = source.run;
        let generation = match &run.provenance {
            Some(recorded) => {
                let generations = self.engine.generations.get().ok_or_else(unavailable)?;
                Some(generations.restore(&recorded.config_generation).await?)
            }
            None => None,
        };
        let run_id = reserved.cloned().unwrap_or_else(|| new_id(IdPrefix::Run));
        if !own {
            let n = u32::try_from(attempts.len()).unwrap() + 1;
            let reservation = json!({
                "runId": run_id, "sourceRunId": source_run_id, "checkpointStepRunId": seed.step_run_id,
            });
            let key = checkpoint_attempt_key(source_run_id, n);
            execution.put_generation(&key, reservation).await?;
        }
        let vars = inputs
            .as_ref()
            .map_or_else(|| first.vars.clone(), |inputs| inputs.vars.clone());
        let start = StartRunOptions {
            actor: options.actor.clone(),
            workflow_id: Some(run.workflow_id),
            workflow_version: Some(run.workflow_version),
            expected_workflow_revision: run.provenance.map(|recorded| recorded.workflow.revision),
            vars: Some(vars.into_iter().collect()),
            workspace: Some(run.workspace),
            request_id: run.request_id,
            work_item_id: run.work_item_id,
            overrides: run.overrides,
            admission_run_id: options.admission_run_id.clone(),
            direct_admission_id: options.direct_admission_id.clone(),
            checkpoint: Some(StartCheckpoint { run_id, seed, inputs }),
            ..StartRunOptions::default()
        };
        self.start_run(start, generation).await
    }

    pub(super) async fn retired_reservation(&self, source_run_id: &str, attempt: &str) -> Result<()> {
        let lease = self.source_lease(source_run_id).await?;
        let leases = &*self.stores().leases;
        let retired = with_ownership(leases, &lease, async || {
            let refuse = |message: String| Err(run_state(message, source_run_id, attempt));
            let execution = &*self.stores().execution;
            let attempts = checkpoint_attempts(execution, source_run_id).await?;
            if attempts.last().is_none_or(|latest| latest.run_id != attempt) {
                return refuse(format!(
                    "{attempt} is not the latest checkpoint attempt of run {source_run_id}"
                ));
            }
            if self.stores().events.last_seq(attempt).await?.is_some() {
                return refuse(format!(
                    "checkpoint attempt {attempt} was created; it is a run, not a reservation"
                ));
            }
            if execution.get_inputs(attempt).await?.is_some() {
                return refuse(format!(
                    "checkpoint attempt {attempt} has execution inputs and no log: its creation may have begun, so it \
                     cannot be retired; reconcile its admission"
                ));
            }
            if checkpoint_reservation_retired(execution, attempt).await? {
                return Ok(());
            }
            let retired = json!({ "sourceRunId": source_run_id });
            execution
                .put_generation(&checkpoint_retired_key(attempt), retired)
                .await
        })
        .await;
        leases.release(&lease).await?;
        retired
    }
}
