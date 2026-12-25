//! What a person does to a run: `answerOwned`, `cancel` and the rest of the control surface.

use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Result, json};
use orrery_core::events::{is_terminal, pending_human_inputs, reduce_run};
use orrery_core::ids::{IdPrefix, new_id};
use orrery_model::elicitation::elicitation_of;
use orrery_model::*;
use orrery_run::generation::Generations;
use orrery_run::live_input::{ExecutionActivity, LiveExecution};
use orrery_run::live_sessions::LiveSessions;
use orrery_run::model::{AgentRegistry, EventDraft, WorkflowRegistry};
use orrery_run::orchestrator::*;
use orrery_store::{Lease, LeaseRequest, describe_lease, execution_events, owns_lease, with_ownership};

use super::Runs;

/// `openSteps`, by id.
pub(super) fn open_steps(state: &RunState) -> Vec<String> {
    let open = |step: &&StepRun| {
        matches!(
            step.status,
            StepStatus::Scheduled | StepStatus::Running | StepStatus::Waiting
        )
    };
    state.steps.values().filter(open).map(|step| step.id.clone()).collect()
}

fn no_pending(request_id: &str) -> OrreryError {
    OrreryError::new(ErrorCode::RunState, format!("no pending human input '{request_id}'"))
        .with_details(json!({ "requestId": request_id }))
}

impl Runs {
    /// A lease of its own for one change to a run's log.
    pub(super) async fn mutation_lease(&self, run_id: &str) -> Result<(Lease, bool)> {
        let holder = new_id(IdPrefix::Orchestrator);
        let request = LeaseRequest {
            resource: run_lease_resource(run_id),
            holder: holder.clone(),
            ..LeaseRequest::default()
        };
        let lease = self.stores().leases.acquire(request).await?;
        let ours = owns_lease(&lease, &holder);
        Ok((lease, ours))
    }

    pub(super) async fn append(&self, run_id: &str, event: impl Into<EventDraft>) -> Result<()> {
        let event = event.into().for_run(run_id);
        self.stores().events.append(event).await.map(drop)
    }

    /// `cancel`, for a run without child runs of its own steps.
    pub(super) async fn end(
        &self,
        run_id: &str,
        reason: Option<String>,
        actor: Option<MutationActor>,
        guard: Option<CancelGuard>,
    ) -> Result<()> {
        let live = self.live.borrow().get(run_id).cloned();
        if let Some(rc) = live {
            if rc.abort.signal().aborted() {
                return Ok(());
            }
            if let Some(check) = guard.as_ref().and_then(|guard| guard.before_cancel.clone()) {
                check().await?;
            }
            rc.cancel_actor.replace(actor);
            rc.cancel_command_id.replace(guard.and_then(|guard| guard.command_id));
            rc.abort.abort(reason.unwrap_or_else(|| "cancelled".to_owned()));
            return Ok(());
        }
        let state = self.get_state(run_id).await?;
        if is_terminal(&state) {
            return Ok(());
        }
        for child in state.steps.values().flat_map(|step| &step.child_run_ids) {
            Box::pin(self.end(child, reason.clone(), actor.clone(), None)).await?;
        }
        let (lease, ours) = self.mutation_lease(run_id).await?;
        if !ours {
            let (pid, host) = (lease.pid, &lease.host);
            let message = format!(
                "run {run_id} is being interpreted by pid {pid} on {host}: cancel it there, or take the lease with \
                 'orrery leases break {run_id} --force'"
            );
            let mut details = JsonObject::from_iter([("runId".to_owned(), json!(run_id))]);
            details.extend(describe_lease(&lease));
            return Err(OrreryError::new(ErrorCode::RunLeased, message).with_details(Json::Object(details)));
        }
        let leases = &*self.stores().leases;
        let ended = with_ownership(leases, &lease, async || {
            let fresh = self.execution_state(run_id).await?;
            if is_terminal(&fresh) {
                return Ok(());
            }
            if let Some(check) = guard.as_ref().and_then(|guard| guard.before_cancel.clone()) {
                check().await?;
            }
            for step_run_id in open_steps(&fresh) {
                self.append(run_id, StepCancelled { step_run_id }).await?;
            }
            let cancelled = RunCancelled {
                reason: reason.filter(|reason| !reason.is_empty()),
                actor,
                command_id: guard.and_then(|guard| guard.command_id),
            };
            self.append(run_id, cancelled).await
        })
        .await;
        leases.release(&lease).await?;
        ended
    }

    async fn accept(&self, input: AnswerInput) -> Result<HumanInputRequest> {
        let waiting = self.pending_inputs(input.run_id.as_deref(), None).await?;
        let request = waiting.into_iter().find(|request| request.id == input.request_id);
        let run_id = request.ok_or_else(|| no_pending(&input.request_id))?.run_id;
        let (lease, ours) = self.mutation_lease(&run_id).await?;
        if !ours {
            let message = format!("run {run_id} is being modified");
            return Err(OrreryError::new(ErrorCode::RunLeased, message));
        }
        let leases = &*self.stores().leases;
        let answered = with_ownership(leases, &lease, async || self.answer_owned(&run_id, input).await).await;
        leases.release(&lease).await?;
        answered
    }

    async fn answer_owned(&self, run_id: &str, input: AnswerInput) -> Result<HumanInputRequest> {
        let events = execution_events(self.stores().events.read(run_id).await?, &*self.stores().execution).await?;
        let state = reduce_run(&events)?;
        let mut waiting = pending_human_inputs(&state).into_iter();
        let request = waiting.find(|request| request.id == input.request_id).cloned();
        let request = request.ok_or_else(|| no_pending(&input.request_id))?;
        let expired = |message: &str| {
            Err(OrreryError::new(ErrorCode::RunState, message).with_details(json!({ "liveInputState": "expired" })))
        };
        if request.kind == HumanInputRequestKind::Permission {
            return expired("tool permission callbacks cannot be answered from a parked log");
        }
        if elicitation_of(Some(&request.context.clone().into_iter().collect())).is_some() {
            return expired("an agent's question cannot be answered from a parked log");
        }
        let status = state.run.status;
        if status != RunStatus::Paused {
            let message = format!("run {run_id} is {status}, not paused: answer it through the process running it");
            return Err(OrreryError::new(ErrorCode::RunState, message)
                .with_details(json!({ "runId": run_id, "status": status })));
        }
        let run = &state.run;
        let definition = self
            .definition_for(&run.workflow_id, &run.workflow_version, true)
            .await?;
        let node = state.steps.get(&request.step_run_id).map(|step| &step.node_id);
        let revision = match node.and_then(|node| definition.nodes.get(node)) {
            Some(NodeDef::Gate(node)) => node.revision.as_ref(),
            Some(NodeDef::Decision(node)) => node.revision.as_ref(),
            _ => None,
        };
        if revision.is_some_and(|revision| revision.action_id == input.answer) {
            let message = "Use Request changes with explicit corrective input for this branch";
            return Err(OrreryError::new(ErrorCode::NotSupported, message));
        }
        if !request.options.is_empty() && !request.options.iter().any(|option| option.id == input.answer) {
            let message = "the answer is not an offered option";
            return Err(OrreryError::new(ErrorCode::RunState, message));
        }
        if let Some(check) = &input.guard.before_answer {
            check(request.clone(), state.clone()).await?;
        }
        let answered = HumanAnswered {
            note: input.note.filter(|note| !note.is_empty()),
            actor: input.actor,
            command_id: input.guard.command_id.clone(),
            ..HumanAnswered::new(request.step_run_id.clone(), request.id.clone(), input.answer.clone())
        };
        self.append(run_id, answered).await?;
        if let Some(after) = &input.after_answer {
            let accepted = HumanInputRequest {
                answer: Some(input.answer.clone()),
                ..request.clone()
            };
            after(accepted, state.clone()).await?;
        }
        let public = reduce_run(&self.stores().events.read(run_id).await?)?;
        Ok(public.human_inputs[&request.id].clone())
    }
}

#[async_trait(?Send)]
impl OrchestratorControl for Runs {
    fn lease_holder(&self) -> &str {
        self.engine.lease_holder()
    }
    fn live_input(&self) -> Option<Rc<dyn LiveExecution>> {
        self.engine.live_input.get()
    }
    fn live_sessions(&self) -> &Rc<LiveSessions> {
        self.engine.live_sessions()
    }
    fn generations(&self) -> Option<Rc<dyn Generations>> {
        self.engine.generations.get()
    }
    fn agents(&self) -> Rc<AgentRegistry> {
        self.engine.agents.clone()
    }
    fn workflows(&self) -> Rc<WorkflowRegistry> {
        OrchestratorControl::workflows(&*self.engine)
    }
    fn resolve_definition(&self, workflow_id: &str) -> Result<Arc<WorkflowDefinition>> {
        self.engine.resolve_definition(workflow_id)
    }
    fn runtime_activity(&self) -> Option<Rc<dyn ExecutionActivity>> {
        self.engine.runtime_activity.get()
    }

    async fn list_runs(&self) -> Result<Vec<String>> {
        self.engine.list_runs().await
    }
    async fn list_run_summaries(&self) -> Result<Vec<RunSummary>> {
        self.engine.list_run_summaries().await
    }
    async fn pending_inputs(
        &self,
        run_id: Option<&str>,
        include: Option<IncludeRun>,
    ) -> Result<Vec<HumanInputRequest>> {
        self.engine.pending_inputs(run_id, include).await
    }

    async fn answer(&self, input: AnswerInput) -> Result<HumanInputRequest> {
        let (own, request_id) = (self.own(), input.request_id.clone());
        let accept = async move { own.accept(input).await };
        self.answered.call(request_id, accept).await
    }

    async fn review_effect(
        &self,
        run_id: &str,
        step_run_id: &str,
        decision: EffectReviewDecision,
        options: ReviewOptions,
    ) -> Result<RunState> {
        self.reviewed_effect(run_id, step_run_id, decision, options).await
    }
    async fn restore_files(&self, _: &str, _: &str, _: RestoreFilesOptions) -> Result<RestoredFiles> {
        unimplemented!()
    }
    async fn list_claims(&self, run_id: Option<&str>) -> Result<Vec<HeldClaim>> {
        self.engine.list_claims(run_id).await
    }
    async fn release_claim(&self, _: &str, _: bool) -> Result<HeldClaim> {
        unimplemented!()
    }
    async fn list_leases(&self) -> Result<Vec<HeldRunLease>> {
        self.engine.list_leases().await
    }
    async fn break_lease(&self, run_id: &str, force: bool, descendants: bool) -> Result<Vec<HeldRunLease>> {
        self.engine.break_lease(run_id, force, descendants).await
    }
}

#[async_trait(?Send)]
impl ContinuationRuns for Runs {
    async fn attach_continuation(&self, run_id: &str, before_execute: BeforeExecute) -> Result<ContinuationAttachment> {
        self.attached_continuation(run_id, before_execute).await
    }
}
