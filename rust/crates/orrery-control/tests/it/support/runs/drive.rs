//! Taking a run's lease and walking its graph: `runAttachment`, `executeLeased`,
//! `executeContinuationLeased` and `execute`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::admission_execution::prepare_admission_execution;
use orrery_admission::revision::seam::DeclareRevision;
use orrery_base::{
    ErrorCode, JsonObject, OrreryError, Promise, Result, Subscription, describe_error, json, silent_logger,
};
use orrery_core::events::{is_terminal, is_terminal_status};
use orrery_core::expr::{JsValue, evaluate_condition};
use orrery_core::ids::{IdPrefix, new_id};
use orrery_core::workflow::{outgoing, workflow_revision};
use orrery_engine::executors::seams::StepSeams;
use orrery_js::json::to_value;
use orrery_model::recovery::needs_effect_review;
use orrery_model::*;
use orrery_run::Services;
use orrery_run::human_input::is_human_input_pending;
use orrery_run::live_input::ExecutionActivityReason;
use orrery_run::orchestrator::*;
use orrery_run::run_context::{RunContext, RunContextDeps, WorkItemProjectionSink};
use orrery_run::step::StepOutcome;
use orrery_store::{
    ExecutionInputs, HeldLease, KeepLeaseOptions, LeaseRequest, Stores, describe_lease, keep_lease, owns_lease,
    unavailable,
};
use orrery_sys::crypto::random_uuid;

use super::super::agent::Held as Session;
use super::step::Step;
use super::{Runs, created_of};

pub struct NoWorkItems;

#[async_trait(?Send)]
impl WorkItemProjectionSink for NoWorkItems {
    async fn project(&self, _: &Stores, _: &RunState, _: &str, _: &str) -> Result<()> {
        Ok(())
    }
}

/// The run's lease, renewed while it is driven.
struct Held {
    lease: HeldLease,
    lost: Rc<Cell<bool>>,
    /// The run to stop when the lease goes.
    stops: Rc<RefCell<Option<Rc<RunContext>>>>,
}

impl Held {
    /// The run has its lease from here on. Fails when that was lost while the run was read.
    fn give(&self, rc: &Rc<RunContext>, message: String) -> Result<()> {
        rc.lease.replace(Some(self.lease.lease()));
        self.stops.replace(Some(rc.clone()));
        if self.lost.get() || !self.lease.held() {
            rc.lease_lost.set(true);
            return Err(OrreryError::new(ErrorCode::RunLeased, message).with_details(json!({ "runId": rc.id })));
        }
        Ok(())
    }
}

fn reviewed(state: &RunState) -> Result<()> {
    let last = state.step_order.last().and_then(|id| state.steps.get(id));
    match last.filter(|step| needs_effect_review(step)) {
        Some(step) => Err(OrreryError::new(
            ErrorCode::EffectReviewRequired,
            format!(
                "step '{}' ({}) of run {} started and never finished",
                step.node_id, step.id, state.run.id
            ),
        )),
        None => Ok(()),
    }
}

/// The question a continuation goes on from is a sealed run's own open decision.
fn awaits_a_decision(rc: &RunContext, first: Option<OrreryEvent>) -> bool {
    let sealed = first.as_ref().is_some_and(|first| {
        first.execution_payload_ref.is_some() && created_of(first).is_some_and(|created| created.workflow_stored)
    });
    let state = rc.state.borrow();
    let Some(last) = state.step_order.last().and_then(|id| state.steps.get(id)) else {
        return false;
    };
    let asks = match rc.definition.nodes.get(&last.node_id) {
        Some(NodeDef::Gate(_)) => true,
        Some(NodeDef::Decision(node)) => matches!(node.source, DecisionSource::Human(_)),
        _ => false,
    };
    let mut inputs = state.human_inputs.values().filter(|input| input.step_run_id == last.id);
    let input = inputs.next().filter(|_| inputs.next().is_none());
    sealed
        && state.run.provenance.is_some()
        && rc.generation.borrow().is_some()
        && state.run.parent_run_id.is_none()
        && state.run.status == RunStatus::Paused
        && matches!(last.status, StepStatus::Waiting | StepStatus::Running)
        && asks
        && input.is_some_and(|input| input.kind == HumanInputRequestKind::Decision && input.live_decision.is_none())
}

impl Runs {
    fn enter_execution(&self) -> Result<Option<Subscription>> {
        let activity = self.engine.runtime_activity.get();
        let enter = |activity: Rc<dyn orrery_run::live_input::ExecutionActivity>| {
            activity.enter(ExecutionActivityReason::Execution, false)
        };
        activity.map(enter).transpose()
    }

    /// `runAttachment`.
    pub(super) fn attachment(&self, run_id: &str, recovery: bool) -> Result<Promise<Result<RunState>>> {
        if let Some(running) = self.running.borrow().get(run_id) {
            return Ok(running.clone());
        }
        let activity = self.enter_execution()?;
        let (own, id) = (self.own(), run_id.to_owned());
        let running = Promise::spawn(async move {
            let driven = own.execute_leased(&id, recovery).await;
            own.settled(&id, driven, activity).await
        });
        self.running.borrow_mut().insert(run_id.to_owned(), running.clone());
        Ok(running)
    }

    /// `attachContinuation`: answers once `before_execute` has passed; the run goes on.
    pub(super) async fn attached_continuation(
        &self,
        run_id: &str,
        before_execute: BeforeExecute,
    ) -> Result<ContinuationAttachment> {
        if self.running.borrow().contains_key(run_id) {
            return Err(OrreryError::new(ErrorCode::RunLeased, "execution is already attached"));
        }
        let activity = self.enter_execution()?;
        let (attached, acknowledge) = Promise::with_resolver();
        let (own, id) = (self.own(), run_id.to_owned());
        let completion = Promise::spawn(async move {
            let acknowledged = acknowledge.clone();
            let driven = own
                .execute_continuation(&id, before_execute, move || acknowledged.resolve(Ok(())))
                .await;
            let settled = own.settled(&id, driven, activity).await;
            if let Err(error) = &settled {
                acknowledge.resolve(Err(error.clone()));
            }
            settled
        });
        self.running.borrow_mut().insert(run_id.to_owned(), completion.clone());
        attached.await?;
        Ok(ContinuationAttachment {
            run_id: run_id.to_owned(),
            completion,
        })
    }

    async fn settled(&self, run_id: &str, driven: Result<()>, activity: Option<Subscription>) -> Result<RunState> {
        let state = match driven {
            Ok(()) => self.retire(run_id).await,
            Err(error) => Err(error),
        };
        self.running.borrow_mut().remove(run_id);
        self.live.borrow_mut().remove(run_id);
        drop(activity);
        state
    }

    /// `retireStoppedContext`: close a run that was cancelled while it was parking (#1545).
    async fn retire(&self, run_id: &str) -> Result<RunState> {
        let rc = self.live.borrow_mut().remove(run_id);
        let Some(rc) = rc else {
            return self.get_state(run_id).await;
        };
        let finished = is_terminal(&rc.state.borrow());
        if !rc.abort.signal().aborted() || rc.lease_lost.get() || finished {
            return Ok(rc.public_state());
        }
        let reason = rc.abort.signal().reason().map(|reason| reason.to_js_string());
        let actor = rc.cancel_actor.borrow().clone();
        let command_id = rc.cancel_command_id.borrow().clone();
        let guard = CancelGuard {
            command_id,
            before_cancel: None,
        };
        let _ = self.end(run_id, reason, actor, Some(guard)).await;
        self.get_state(run_id).await
    }

    /// `takeRunLease`.
    async fn take_lease(&self, run_id: &str, note: &str) -> Result<Held> {
        let holder = self.engine.lease_holder();
        let request = LeaseRequest {
            resource: run_lease_resource(run_id),
            holder: holder.to_owned(),
            ttl_ms: None,
            note: Some(note.to_owned()),
        };
        let lease = self.stores().leases.acquire(request).await?;
        if !owns_lease(&lease, holder) {
            let (pid, host, renewed_at) = (lease.pid, &lease.host, &lease.renewed_at);
            let message = format!(
                "run {run_id} is already being interpreted by pid {pid} on {host} (last heartbeat {renewed_at}): wait \
                 for it, or take the lease with 'orrery leases break {run_id} --force'"
            );
            let mut details = JsonObject::from_iter([("runId".to_owned(), json!(run_id))]);
            details.extend(describe_lease(&lease));
            return Err(OrreryError::new(ErrorCode::RunLeased, message).with_details(Json::Object(details)));
        }
        let lost = Rc::new(Cell::new(false));
        let stops: Rc<RefCell<Option<Rc<RunContext>>>> = Rc::default();
        let (gone, running) = (lost.clone(), stops.clone());
        let options = KeepLeaseOptions {
            on_lost: Some(Rc::new(move || {
                gone.set(true);
                if let Some(rc) = running.borrow().as_ref() {
                    rc.lease_lost.set(true);
                    rc.abort.abort("the lease was taken away");
                }
            })),
            ..KeepLeaseOptions::default()
        };
        Ok(Held {
            lease: keep_lease(self.stores().leases.clone(), lease, options),
            lost,
            stops,
        })
    }

    /// `loadContext`.
    async fn load(&self, run_id: &str) -> Result<Rc<RunContext>> {
        let first = self.first_event(run_id).await?;
        let Some(created) = first.as_ref().and_then(created_of).cloned() else {
            return Err(OrreryError::new(
                ErrorCode::RunNotFound,
                format!("run {run_id} not found"),
            ));
        };
        let (id, version) = (&created.workflow_id, &created.workflow_version);
        let definition = self.definition_for(id, version, created.workflow_stored).await?;
        let own = self.own();
        let deps = RunContextDeps {
            stores: self.stores().clone(),
            clock: self.clock().clone(),
            logger: silent_logger(),
            load_state: Rc::new(move |id| {
                let own = own.clone();
                Box::pin(async move { own.execution_state(&id).await })
            }),
            work_items: Rc::new(NoWorkItems),
        };
        let rc = RunContext::load(run_id, definition.clone(), deps).await?;
        if let Some(provenance) = &created.provenance {
            let generations = self.engine.generations.get().ok_or_else(unavailable)?;
            let generation = generations.restore(&provenance.config_generation).await?;
            if workflow_revision(&definition) != provenance.workflow.revision {
                return Err(unavailable());
            }
            rc.generation.replace(Some(generation));
        }
        self.live.borrow_mut().insert(run_id.to_owned(), rc.clone());
        Ok(rc)
    }

    /// What every attachment checks under the lease, before anything of the run is written.
    async fn prepare(&self, rc: &RunContext, recovery: bool) -> Result<()> {
        if let Some(live) = self.engine.live_input.get() {
            live.prepare_execution(&rc.id).await?;
        }
        let runtime = self.admission_execution.borrow().clone();
        prepare_admission_execution(self.stores(), rc, runtime.as_deref(), recovery).await
    }

    async fn give_back(&self, run_id: &str, held: Held) -> Result<()> {
        if let Some(live) = self.engine.live_input.get() {
            live.release_execution(run_id);
        }
        held.lease.release().await
    }

    async fn execute_leased(&self, run_id: &str, recovery: bool) -> Result<()> {
        reviewed(&self.get_state(run_id).await?)?;
        let summary = self.get_summary(run_id).await?;
        if is_terminal_status(summary.status) {
            return Ok(());
        }
        let held = self.take_lease(run_id, &summary.workflow_id).await?;
        let drive = async {
            let rc = self.load(run_id).await?;
            let message = format!(
                "the lease on run {run_id} was taken away while its log was being loaded here; this interpreter \
                 stopped without writing. The run is now whoever holds the lease's to drive."
            );
            held.give(&rc, message)?;
            if is_terminal(&rc.state.borrow()) {
                return Ok(());
            }
            reviewed(&rc.state.borrow())?;
            rc.with_ownership(async || self.prepare(&rc, recovery).await).await?;
            self.execute(&rc).await
        };
        let driven = drive.await;
        self.give_back(run_id, held).await?;
        driven
    }

    async fn execute_continuation(
        &self,
        run_id: &str,
        before_execute: BeforeExecute,
        acknowledge: impl FnOnce(),
    ) -> Result<()> {
        let summary = self.get_summary(run_id).await?;
        if summary.status != RunStatus::Paused {
            let message = "continuation requires a paused root";
            return Err(OrreryError::new(ErrorCode::RunState, message));
        }
        let held = self.take_lease(run_id, &summary.workflow_id).await?;
        let drive = async {
            let rc = self.load(run_id).await?;
            held.give(&rc, "continuation execution lease was lost".to_owned())?;
            reviewed(&rc.state.borrow())?;
            rc.with_ownership(async || {
                if !awaits_a_decision(&rc, self.first_event(run_id).await?) {
                    let message = "continuation requires a sealed durable root decision boundary";
                    return Err(OrreryError::new(ErrorCode::RunState, message));
                }
                self.prepare(&rc, true).await?;
                before_execute(rc.clone()).await
            })
            .await?;
            acknowledge();
            self.execute(&rc).await
        };
        let driven = drive.await;
        self.give_back(run_id, held).await?;
        driven
    }

    async fn execute(&self, rc: &Rc<RunContext>) -> Result<()> {
        let Err(error) = self.walk(rc).await else { return Ok(()) };
        if rc.lease_lost.get() {
            let message = format!(
                "the lease on run {} was taken away while it was being interpreted here; this interpreter stopped \
                 without writing. The run is now whoever holds the lease's to drive.",
                rc.id
            );
            return Err(OrreryError::new(ErrorCode::RunLeased, message).with_details(json!({ "runId": rc.id })));
        }
        if !error.is(ErrorCode::Cancelled) && !rc.abort.signal().aborted() {
            return self.fail(rc, info(&error)).await;
        }
        let open = super::control::open_steps(&rc.state.borrow());
        for step_run_id in open {
            rc.emit(StepCancelled { step_run_id }).await?;
        }
        let actor = rc.cancel_actor.borrow().clone();
        let command_id = rc.cancel_command_id.borrow().clone();
        let cancelled = RunCancelled {
            reason: Some(error.message().to_owned()),
            actor,
            command_id,
        };
        rc.emit(cancelled).await.map(drop)
    }

    async fn fail(&self, rc: &RunContext, error: ErrorInfo) -> Result<()> {
        rc.emit(RunFailed { error }).await.map(drop)
    }

    async fn complete(&self, rc: &RunContext, result: &StepResult) -> Result<bool> {
        let Some(outcome) = result.outcome else {
            return Ok(false);
        };
        let message = result.message.clone().filter(|message| !message.is_empty());
        rc.emit(RunCompleted { outcome, message }).await?;
        Ok(true)
    }

    async fn walk(&self, rc: &Rc<RunContext>) -> Result<()> {
        let status = rc.state.borrow().run.status;
        match status {
            RunStatus::Created => drop(rc.emit(RunStarted {}).await?),
            RunStatus::Paused => drop(rc.emit(RunResumed {}).await?),
            _ => {}
        }
        let last = {
            let state = rc.state.borrow();
            state.step_order.last().and_then(|id| state.steps.get(id)).cloned()
        };
        let (mut node_id, mut attempt) = (rc.definition.start.clone(), 1);
        if let Some(last) = last {
            if last.status == StepStatus::Completed {
                let result = last.result.clone().unwrap_or_default();
                if self.complete(rc, &result).await? {
                    return Ok(());
                }
                let next = self.route(rc, &last.node_id, &result).await?;
                let message = format!("resume: no route from completed step {}", last.node_id);
                node_id = next.ok_or_else(|| OrreryError::new(ErrorCode::RunState, message))?.to;
            } else {
                if last.status != StepStatus::Failed {
                    let step_run_id = last.id.clone();
                    rc.emit(StepCancelled { step_run_id }).await?;
                }
                (node_id, attempt) = (last.node_id, last.attempt + 1);
            }
        }
        let mut via = None;
        loop {
            // The TypeScript waits for the next turn of the event loop here, once for each step.
            tokio::task::yield_now().await;
            rc_check(rc)?;
            let step_run_id = new_id(IdPrefix::StepRun);
            let node = rc.definition.nodes[&node_id].clone();
            let scheduled = StepScheduled {
                via_edge: via,
                ..StepScheduled::new(step_run_id.clone(), node_id.clone(), node.r#type().to_owned(), attempt)
            };
            rc.emit(scheduled).await?;
            let outcome = self.step(rc, &step_run_id, &node_id, node).await?;
            rc_check(rc)?;
            let result = match outcome {
                StepOutcome::Paused { reason, .. } => {
                    let reason = Some(reason);
                    return rc.emit(RunPaused { reason }).await.map(drop);
                }
                StepOutcome::Failed { error, .. } => {
                    let error = info(&error.into_error());
                    rc.emit(StepFailed::new(step_run_id, error.clone(), false)).await?;
                    return self.fail(rc, error).await;
                }
                StepOutcome::Completed { result } => result,
            };
            let completed = StepCompleted {
                step_run_id,
                result: result.clone(),
            };
            rc.emit(completed).await?;
            if self.complete(rc, &result).await? {
                return Ok(());
            }
            let edge = self.route(rc, &node_id, &result).await?;
            let message = format!("no outgoing edge matched from '{node_id}'");
            let edge = edge.ok_or_else(|| OrreryError::new(ErrorCode::WorkflowInvalid, message))?;
            via = Some(StepScheduledViaEdge {
                label: edge.label.filter(|label| !label.is_empty()),
                ..StepScheduledViaEdge::new(edge.from)
            });
            (node_id, attempt) = (edge.to, 1);
        }
    }

    async fn route(&self, rc: &RunContext, node_id: &str, result: &StepResult) -> Result<Option<Edge>> {
        let edges: Vec<Edge> = outgoing(&*rc.definition, node_id).cloned().collect();
        let asks = |edge: &&Edge| edge.when.as_ref().is_some_and(|when| !when.is_empty());
        if edges.iter().any(|edge| asks(&edge)) {
            let mut extra = JsonObject::from_iter([("result".to_owned(), to_value(result))]);
            let choice = result.choice.clone().or_else(|| rc.last_choice());
            extra.extend(choice.map(|choice| ("choice".to_owned(), json!(choice))));
            let context = JsValue::from(&rc.eval_context(Some(extra)).await?);
            for edge in edges.iter().filter(asks) {
                if evaluate_condition(edge.when.as_deref().unwrap(), &context, &Default::default())? {
                    return Ok(Some(edge.clone()));
                }
            }
        }
        Ok(edges.iter().find(|edge| !asks(edge)).cloned())
    }

    async fn step(&self, rc: &Rc<RunContext>, step_run_id: &str, node_id: &str, node: NodeDef) -> Result<StepOutcome> {
        let engine = &self.engine;
        let Some(executor) = engine.executors.get(node.r#type()) else {
            let message = format!("no executor registered for node type '{}'", node.r#type());
            return Ok(StepOutcome::failed(ErrorCode::NotSupported, message));
        };
        rc.emit(StepStarted::new(step_run_id.to_owned())).await?;
        let mut services = Services::default();
        if let Some(declare) = declaration(rc, step_run_id, &node) {
            services.insert(Rc::new(StepSeams {
                declare_revision: Some(declare),
                ..StepSeams::default()
            }));
        }
        services.insert(Rc::new(Session {
            live: engine.live_input.get(),
            sessions: engine.live_sessions().clone(),
        }));
        let step = Step {
            run: rc.clone(),
            id: step_run_id.to_owned(),
            node_id: node_id.to_owned(),
            node: Rc::new(node),
            workspace: rc.workspace(),
            signal: rc.abort.signal(),
            logger: rc.logger(),
            clock: self.clock().clone(),
            human_input: engine.human_input.get(),
            agents: engine.agents.clone(),
            templates: engine.templates.clone(),
            workflows: self.workflows(),
            services,
        };
        match executor.execute(Rc::new(step)).await {
            Err(error) if rc.abort.signal().aborted() => Err(error),
            Err(error) if is_human_input_pending(&error) => Ok(StepOutcome::paused(error.message())),
            Err(error) => {
                let described = describe_error(&error);
                Ok(StepOutcome::failed(described.code, described.message))
            }
            outcome => outcome,
        }
    }
}

/// A gate that offers a revision declares it: the marker that `declareRevision` of
/// packages/engine/src/revision-runtime.ts writes, without its publication guards.
pub fn declaration(rc: &Rc<RunContext>, step_run_id: &str, node: &NodeDef) -> Option<DeclareRevision> {
    let capability = match node {
        NodeDef::Gate(node) => node.revision.clone(),
        NodeDef::Decision(node) => node.revision.clone(),
        _ => None,
    }?;
    let (rc, step_run_id) = (rc.clone(), step_run_id.to_owned());
    Some(Rc::new(move |query| {
        let (rc, step_run_id, capability) = (rc.clone(), step_run_id.clone(), capability.clone());
        Box::pin(async move {
            let run = rc.state.borrow().run.clone();
            let provenance = run.provenance.ok_or_else(unavailable)?;
            // `promote`: a journal entry is kept from readers, so the run needs private inputs.
            let (id, version) = (run.workflow_id, run.workflow_version);
            let material = ExecutionInputs::new(Vec::new(), Vec::new(), rc.id.clone(), id, version, run.vars);
            rc.inherit_sensitivity(&material).await?;
            let destination_id = random_uuid();
            let boundary = json!({
                "target": {
                    "runId": rc.id, "stepRunId": step_run_id, "requestId": query.request_id,
                    "destinationId": destination_id, "expectedRevision": random_uuid(),
                },
                "capability": capability,
                "destinationDescription": capability.destination_node_id,
                "attemptId": new_id(IdPrefix::StepRun),
                "generationId": provenance.config_generation,
                "workflowRevision": provenance.workflow.revision,
                "status": "waiting",
            });
            let entry = json!({ "version": 1, "entry": { "kind": "boundary", "boundary": boundary } });
            let declared = RevisionRecorded {
                entry: Some(orrery_js::json::from_value(entry).unwrap()),
                ..RevisionRecorded::new(destination_id)
            };
            rc.emit(declared).await.map(drop)
        })
    }))
}

fn rc_check(rc: &RunContext) -> Result<()> {
    match rc.abort.signal().reason() {
        Some(reason) => Err(OrreryError::new(ErrorCode::Cancelled, reason.to_js_string())),
        None => Ok(()),
    }
}

/// `describeError`, as an event keeps it.
fn info(error: &OrreryError) -> ErrorInfo {
    let described = describe_error(error);
    let mut value = json!({ "code": described.code, "message": described.message });
    if let Some(details) = described.details {
        value["details"] = Json::Object(details);
    }
    orrery_js::json::from_value(value).unwrap()
}

use orrery_base::Json;
