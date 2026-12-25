//! A person's answer to a question a parked run waits on.

use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_core::events::{pending_human_inputs, reduce_run};
use orrery_core::ids::IdPrefix;
use orrery_model::elicitation::elicitation_of;
use orrery_model::{HumanAnswered, HumanInputRequest, HumanInputRequestKind, NodeDef, OrreryEventPayload, RunStatus};
use orrery_run::orchestrator::{AnswerInput, run_lease_resource};
use orrery_store::{LeaseRequest, execution_events, owns_lease, unavailable, with_ownership};

use super::{Orchestrator, given};

fn not_pending(request_id: &str) -> OrreryError {
    let message = format!("no pending human input '{request_id}'");
    OrreryError::new(ErrorCode::RunState, message).with_details(json!({ "requestId": request_id }))
}

impl Orchestrator {
    /// `answer`: record a human's answer in the run's event log. The run must be parked (`run.paused`);
    /// it is not continued here - call `resume` afterwards. Fails with `RUN_STATE` if the request is not
    /// pending, the run is live in some process, or the answer is not one of the options.
    pub(super) async fn answered(&self, input: AnswerInput) -> Result<HumanInputRequest> {
        let waiting = match given(&input.run_id) {
            Some(run_id) => {
                let state = self.state_of(run_id).await?;
                pending_human_inputs(&state).into_iter().cloned().collect()
            }
            None => self.waiting_questions(None, None).await?,
        };
        let mut waiting = waiting.into_iter();
        let candidate = waiting.find(|request: &HumanInputRequest| request.id == input.request_id);
        let run_id = &candidate.ok_or_else(|| not_pending(&input.request_id))?.run_id;
        // Each mutation has its own holder, including concurrent calls on this instance.
        let request = LeaseRequest {
            resource: run_lease_resource(run_id),
            holder: self.new_id(IdPrefix::Orchestrator),
            ttl_ms: None,
            note: None,
        };
        let holder = request.holder.clone();
        let lease = self.stores.leases.acquire(request).await?;
        if !owns_lease(&lease, &holder) {
            let message = format!("run {run_id} is being modified");
            return Err(OrreryError::new(ErrorCode::RunLeased, message));
        }
        let answered = with_ownership(&*self.stores.leases, &lease, async || {
            self.answer_owned(run_id, &input).await
        })
        .await;
        self.stores.leases.release(&lease).await.and(answered)
    }

    async fn answer_owned(&self, run_id: &str, input: &AnswerInput) -> Result<HumanInputRequest> {
        let AnswerInput { request_id, answer, .. } = input;
        let refused = |message: String| OrreryError::new(ErrorCode::RunState, message);
        // Read the durable log under ownership; a cached paused context may precede another answer.
        let events = self.stores.events.read(run_id).await?;
        let events = execution_events(events, &*self.stores.execution).await?;
        let state = reduce_run(&events)?;
        let pending = pending_human_inputs(&state);
        let request = pending.into_iter().find(|request| request.id == *request_id);
        let request = request.cloned().ok_or_else(|| not_pending(request_id))?;
        let expired = |message: &str| refused(message.to_owned()).with_details(json!({ "liveInputState": "expired" }));
        if request.kind == HumanInputRequestKind::Permission {
            return Err(expired(
                "tool permission callbacks cannot be answered from a parked log",
            ));
        }
        // Nor an agent's question (#1133): the turn that asked it does not outlive its session.
        if elicitation_of(Some(&request.context.clone().into_iter().collect())).is_some() {
            return Err(expired("an agent's question cannot be answered from a parked log"));
        }
        let status = state.run.status;
        if status != RunStatus::Paused {
            let message = format!(
                "run {} is {}, not paused: answer it through the process running it",
                request.run_id,
                status.as_str()
            );
            return Err(refused(message).with_details(json!({ "runId": request.run_id, "status": status })));
        }
        // Preserve pre-versioning restoration; a missing recorded definition refuses before answering.
        let stored = events.iter().find_map(|event| match &event.payload {
            OrreryEventPayload::RunCreated(created) => Some(created.workflow_stored),
            _ => None,
        });
        let definition = self
            .recorded_definition(
                &state.run.workflow_id,
                &state.run.workflow_version,
                stored == Some(true),
            )
            .await?;
        let step = state.steps.get(&request.step_run_id);
        let revision = match step.and_then(|step| definition.nodes.get(&step.node_id)) {
            Some(NodeDef::Gate(gate)) => gate.revision.as_ref(),
            Some(NodeDef::Decision(decision)) => decision.revision.as_ref(),
            _ => None,
        };
        if revision.is_some_and(|revision| revision.action_id == *answer) {
            let message = "Use Request changes with explicit corrective input for this branch";
            return Err(OrreryError::new(ErrorCode::NotSupported, message));
        }
        // An answer is an option's id, never its label: a label may be reworded, and what is recorded
        // here is compared against the options again when the run is re-driven.
        let ids: Vec<&str> = request.options.iter().map(|option| option.id.as_str()).collect();
        if !ids.is_empty() && !ids.contains(&answer.as_str()) {
            let protected = self.stores.execution.get_inputs(run_id).await?.is_some();
            let (message, details) = if protected {
                let message = "the answer is not an offered option".to_owned();
                (message, json!({ "requestId": request_id }))
            } else {
                let message = format!("'{answer}' is not one of: {}", ids.join(", "));
                (message, json!({ "requestId": request_id, "options": ids }))
            };
            return Err(refused(message).with_details(details));
        }
        // Under the run's lease, after every check of its own and before the append: the caller's last
        // word on the exact request it showed and its current authority (#474).
        if let Some(before_answer) = &input.guard.before_answer {
            before_answer(request.clone(), state.clone()).await?;
        }
        // The note is the person's reasoning, not part of the decision: the run branches on `answer`
        // alone, and the note is recorded beside it so the log says why (#238).
        let mut recorded = HumanAnswered::new(request.step_run_id.clone(), request_id.clone(), answer.clone());
        recorded.note = input.note.clone().filter(|note| !note.is_empty());
        recorded.actor.clone_from(&input.actor);
        recorded.command_id = input.guard.command_id.clone().filter(|id| !id.is_empty());
        self.append(run_id, recorded).await?;
        // The exact gate is durably accepted under ownership before a standing rule can be written.
        // Failure of the additional write leaves this one-time answer parked and propagates to the
        // caller; no automatic resume follows it.
        if let Some(after_answer) = &input.after_answer {
            let accepted = HumanInputRequest {
                answer: Some(answer.clone()),
                ..request
            };
            after_answer(accepted, state).await?;
        }
        // Callers receive the public answer shape, not the hydrated private gate context.
        let mut public = reduce_run(&self.stores.events.read(run_id).await?)?;
        public.human_inputs.shift_remove(request_id).ok_or_else(unavailable)
    }
}
