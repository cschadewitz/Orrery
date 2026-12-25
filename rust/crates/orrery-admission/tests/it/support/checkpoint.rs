//! An orchestrator that drives a run in a straight line, for the suites that need a run to have
//! happened. It creates a run and a checkpoint attempt in the order packages/engine/src/orchestrator.ts
//! has, out of the same parts, and knows start, set, custom, gate, subworkflow and end nodes with one
//! edge each. What it writes is a real log in a real store; the engine itself is tested in orrery-engine.
#![allow(dead_code, reason = "each suite that has this module uses its own part of it")]

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_admission::admission_execution::{AdmissionExecutionRuntime, prepare_admission_execution};
use orrery_admission::checkpoint_attempt::{CheckpointSeed, CheckpointSeedOptions, checkpoint_seed};
use orrery_admission::checkpoint_attempts::{
    checkpoint_attempts, checkpoint_reservation_retired, checkpoint_retired_key,
};
use orrery_admission::configuration_provenance::{configured_generation_secrets, launch_provenance};
use orrery_base::{Clock, ErrorCode, Json, JsonObject, LocalBoxFuture, OrreryError, Result, json};
use orrery_core::events::{is_terminal, is_terminal_status, reduce_run, run_summary};
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_core::workflow::workflow_revision;
use orrery_js::json::from_value;
use orrery_model::workflow_inputs::validate_workflow_inputs;
use orrery_model::*;
use orrery_run::execution_inputs::{AlsoProtect, protect_execution_inputs};
use orrery_run::generation::{GenerationMaterial, Generations};
use orrery_run::orchestrator::*;
use orrery_run::run_context::{RunContext, RunContextDeps, WorkItemProjectionSink};
use orrery_store::{EventRange, ExecutionInputs, Lease, LeaseRequest, Stores, owns_lease, unavailable, with_ownership};

/// Where the next run that is created stops, as a process that went away would.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interrupt {
    /// Before anything of the run is written.
    Start,
    /// After its private inputs and before `run.created`.
    Append,
    /// After a checkpoint attempt was created and before its id was returned.
    Answer,
}

/// Plays a custom node: `Err` is what the step fails with, stating that it did nothing outside Orrery.
pub type PlayCustom =
    Rc<dyn Fn(Rc<RunContext>) -> LocalBoxFuture<'static, Result<std::result::Result<(), &'static str>>>>;

/// A custom node that fails until it has failed `times`.
pub fn fails(times: usize) -> PlayCustom {
    let left = Rc::new(Cell::new(times));
    Rc::new(move |_| {
        let failing = left.get() > 0;
        left.set(left.get().saturating_sub(1));
        Box::pin(async move { Ok(if failing { Err("not yet") } else { Ok(()) }) })
    })
}

pub struct Runs {
    this: std::rc::Weak<Runs>,
    stores: Rc<Stores>,
    clock: Rc<dyn Clock>,
    workflows: Vec<Arc<WorkflowDefinition>>,
    custom: PlayCustom,
    holder: String,
    pub generations: RefCell<Option<Rc<dyn Generations>>>,
    pub admission_execution: RefCell<Option<Rc<dyn AdmissionExecutionRuntime>>>,
    pub interrupt: Cell<Option<Interrupt>>,
}

struct NoWorkItems;

#[async_trait(?Send)]
impl WorkItemProjectionSink for NoWorkItems {
    async fn project(&self, _: &Stores, _: &RunState, _: &str, _: &str) -> Result<()> {
        Ok(())
    }
}

fn run_state(message: String, run_id: &str, attempt: &str) -> OrreryError {
    OrreryError::new(ErrorCode::RunState, message).with_details(json!({ "runId": run_id, "attemptRunId": attempt }))
}

fn event(run_id: &str, kind: &str, payload: Json) -> OrreryEventInput {
    from_value(json!({ "type": kind, "runId": run_id, "payload": payload })).expect("an event")
}

pub fn object(value: Json) -> JsonObject {
    value.as_object().expect("an object").clone()
}

/// A run's steps, in the order they were scheduled.
pub fn steps(state: &RunState) -> Vec<&StepRun> {
    state.step_order.iter().map(|id| &state.steps[id]).collect()
}

pub fn step<'a>(state: &'a RunState, node_id: &str) -> &'a StepRun {
    let found = steps(state).into_iter().find(|step| step.node_id == node_id);
    found.expect("a step of this node")
}

/// Each step's node, and whether it was reused.
pub fn reuse(state: &RunState) -> Vec<(&str, bool)> {
    let steps = steps(state).into_iter();
    steps
        .map(|step| (step.node_id.as_str(), step.reused_from.is_some()))
        .collect()
}

impl Runs {
    pub fn new(
        stores: Stores,
        workflows: impl IntoIterator<Item = WorkflowDefinition>,
        custom: PlayCustom,
    ) -> Rc<Self> {
        assert!(stores.events.protects());
        let clock = orrery_base::system_clock();
        Rc::new_cyclic(|this| Runs {
            this: this.clone(),
            stores: Rc::new(stores),
            holder: new_id_at(IdPrefix::Orchestrator, clock.now().unsigned_abs()),
            clock,
            workflows: workflows.into_iter().map(Arc::new).collect(),
            custom,
            generations: RefCell::default(),
            admission_execution: RefCell::default(),
            interrupt: Cell::default(),
        })
    }

    pub async fn start_and_run(&self, options: StartRunOptions) -> RunState {
        let run_id = self.start_run(options, None).await.expect("a run");
        self.run(&run_id).await.expect("its state")
    }

    pub async fn events(&self, run_id: &str) -> Vec<OrreryEvent> {
        self.stores.events.read(run_id).await.expect("a log")
    }

    pub async fn attempts(&self, source_run_id: &str) -> Vec<String> {
        let attempts = checkpoint_attempts(&*self.stores.execution, source_run_id).await;
        attempts
            .expect("the attempts")
            .into_iter()
            .map(|attempt| attempt.run_id)
            .collect()
    }

    pub async fn append(&self, run_id: &str, kind: &str, payload: Json) {
        let written = self.stores.events.append(event(run_id, kind, payload)).await;
        written.expect("an appended event");
    }

    fn id(&self, prefix: IdPrefix) -> String {
        new_id_at(prefix, self.clock.now().unsigned_abs())
    }

    fn interrupted(&self, at: Interrupt) -> Result<()> {
        if self.interrupt.get() != Some(at) {
            return Ok(());
        }
        self.interrupt.take();
        Err(OrreryError::plain("interrupted"))
    }

    /// The configuration a run is started or driven under: its own, or the current one.
    async fn generation(&self, recorded: Option<&RunProvenance>) -> Result<Option<Rc<GenerationMaterial>>> {
        let Some(recorded) = recorded else { return Ok(None) };
        let generations = self.generations.borrow().clone().ok_or_else(unavailable)?;
        generations.restore(&recorded.config_generation).await.map(Some)
    }

    async fn lease(&self, run_id: &str, holder: &str) -> Result<Lease> {
        let request = LeaseRequest {
            resource: run_lease_resource(run_id),
            holder: holder.to_owned(),
            ttl_ms: None,
            note: None,
        };
        let lease = self.stores.leases.acquire(request).await?;
        if owns_lease(&lease, holder) {
            return Ok(lease);
        }
        Err(OrreryError::new(
            ErrorCode::RunLeased,
            format!("run {run_id} is leased"),
        ))
    }

    async fn has_log(&self, run_id: &str) -> Result<bool> {
        Ok(self.stores.events.last_seq(run_id).await?.is_some())
    }

    async fn created(&self, run_id: &str) -> Result<RunCreated> {
        let first = EventRange {
            limit: Some(1),
            ..EventRange::default()
        };
        let first = self.stores.events.read_range(run_id, first).await?.into_iter().next();
        match first.map(|event| event.payload) {
            Some(OrreryEventPayload::RunCreated(created)) => Ok(created),
            _ => Err(unavailable()),
        }
    }

    /// The body of `startCheckpointAttempt`, under the source's lease.
    async fn attempt(&self, options: &CheckpointAttemptOptions, holder: &str) -> Result<String> {
        let source_run_id = &options.run_id;
        let execution = &self.stores.execution;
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
            if self.has_log(prior).await? {
                if !is_terminal_status(self.get_summary(prior).await?.status) {
                    let message = format!(
                        "checkpoint attempt {prior} of run {source_run_id} has not finished; recover from it, or wait"
                    );
                    return Err(run_state(message, source_run_id, prior));
                }
            } else if !checkpoint_reservation_retired(&**execution, prior).await? {
                let message = format!(
                    "checkpoint attempt {prior} of run {source_run_id} was reserved and not created; reconcile its admission, or retire it with 'orrery recovery retire {source_run_id} {prior}'"
                );
                return Err(run_state(message, source_run_id, prior));
            }
        }
        let options = options.clone();
        let CheckpointSeed { seed, source, .. } = checkpoint_seed(
            &self.stores,
            source_run_id,
            CheckpointSeedOptions {
                checkpoint: options.checkpoint,
                principal_id: options.actor.as_ref().map(|actor| actor.principal_id.clone()),
                lease_holder: Some(holder.to_owned()),
                new_step_id: &|| self.id(IdPrefix::StepRun),
            },
        )
        .await?;
        let first = self.created(source_run_id).await?;
        let inputs = execution.get_inputs(source_run_id).await?;
        if first.execution_inputs_stored && inputs.is_none() {
            return Err(unavailable());
        }
        let run = source.run;
        let generation = self.generation(run.provenance.as_ref()).await?;
        let run_id = options
            .admission_run_id
            .clone()
            .unwrap_or_else(|| self.id(IdPrefix::Run));
        if !own {
            let n = u32::try_from(attempts.len()).expect("a few attempts") + 1;
            let reservation = json!({
                "runId": run_id, "sourceRunId": source_run_id, "checkpointStepRunId": seed.step_run_id,
            });
            execution
                .put_generation(&checkpoint_attempt_key(source_run_id, n), reservation)
                .await?;
        }
        let vars = inputs.as_ref().map_or(first.vars, |inputs| inputs.vars.clone());
        let start = StartRunOptions {
            actor: options.actor,
            workflow_id: Some(run.workflow_id),
            workflow_version: Some(run.workflow_version),
            expected_workflow_revision: run.provenance.map(|recorded| recorded.workflow.revision),
            vars: Some(vars.into_iter().collect()),
            workspace: Some(run.workspace),
            request_id: run.request_id,
            work_item_id: run.work_item_id,
            overrides: run.overrides,
            admission_run_id: options.admission_run_id,
            direct_admission_id: options.direct_admission_id,
            checkpoint: Some(StartCheckpoint { run_id, seed, inputs }),
            ..StartRunOptions::default()
        };
        self.start_run(start, generation).await
    }

    /// The body of `retireCheckpointReservation`, under the source's lease.
    async fn retire(&self, source_run_id: &str, attempt: &str) -> Result<()> {
        let execution = &self.stores.execution;
        let refuse = |message: String| Err(run_state(message, source_run_id, attempt));
        let attempts = checkpoint_attempts(&**execution, source_run_id).await?;
        if attempts.last().is_none_or(|latest| latest.run_id != attempt) {
            return refuse(format!(
                "{attempt} is not the latest checkpoint attempt of run {source_run_id}"
            ));
        }
        if self.has_log(attempt).await? {
            return refuse(format!(
                "checkpoint attempt {attempt} was created; it is a run, not a reservation"
            ));
        }
        if execution.get_inputs(attempt).await?.is_some() {
            return refuse(format!(
                "checkpoint attempt {attempt} has execution inputs and no log: its creation may have begun, so it cannot be retired; reconcile its admission"
            ));
        }
        if checkpoint_reservation_retired(&**execution, attempt).await? {
            return Ok(());
        }
        let retired = json!({ "sourceRunId": source_run_id });
        execution
            .put_generation(&checkpoint_retired_key(attempt), retired)
            .await
    }

    async fn context(&self, run_id: &str) -> Result<Rc<RunContext>> {
        let run = self.get_state(run_id).await?.run;
        let kept = self
            .stores
            .workflows
            .get(&run.workflow_id, &run.workflow_version)
            .await?;
        let definition = kept.expect("the definition the run was started on");
        let this = self.this.clone();
        let deps = RunContextDeps {
            stores: self.stores.clone(),
            clock: self.clock.clone(),
            logger: orrery_base::silent_logger(),
            load_state: Rc::new(move |id| {
                let this = this.upgrade().expect("the orchestrator");
                Box::pin(async move { this.get_state(&id).await })
            }),
            work_items: Rc::new(NoWorkItems),
        };
        let rc = RunContext::load(run_id, Arc::new(definition), deps).await?;
        rc.generation.replace(self.generation(run.provenance.as_ref()).await?);
        Ok(rc)
    }

    /// Emit an event of a run that is driven here.
    async fn emit(&self, rc: &RunContext, kind: &str, payload: Json) -> Result<()> {
        rc.emit(event(&rc.id, kind, payload).payload).await.map(drop)
    }

    async fn drive(&self, rc: &Rc<RunContext>) -> Result<()> {
        let status = rc.state.borrow().run.status;
        match status {
            RunStatus::Created => self.emit(rc, "run.started", json!({})).await?,
            RunStatus::Paused => self.emit(rc, "run.resumed", json!({})).await?,
            _ => {}
        }
        let definition = rc.definition.clone();
        let after = |node_id: &str| {
            let mut edges = definition.edges.iter();
            edges.find(|edge| edge.from == node_id).expect("an edge").to.clone()
        };
        let last = steps(&rc.state.borrow()).last().map(|step| (*step).clone());
        let (mut node_id, waiting) = match last {
            None => (definition.start.clone(), None),
            Some(last) if last.status == StepStatus::Completed => (after(&last.node_id), None),
            Some(last) => (last.node_id.clone(), Some(last.id)),
        };
        // A gate that was answered goes on where it stopped.
        if let Some(id) = waiting {
            self.finish_step(rc, &id, json!({})).await?;
            node_id = after(&node_id);
        }
        loop {
            let node = &definition.nodes[&node_id];
            let id = self.id(IdPrefix::StepRun);
            let scheduled = json!({ "stepRunId": id, "nodeId": node_id, "nodeType": node.r#type(), "attempt": 1 });
            self.emit(rc, "step.scheduled", scheduled).await?;
            let started = json!({ "stepRunId": id, "inputArtifactIds": [] });
            self.emit(rc, "step.started", started).await?;
            match node {
                NodeDef::Set(node) => self.emit(rc, "vars.set", json!({ "vars": node.vars })).await?,
                NodeDef::Custom(_) => {
                    let play = self.custom.clone();
                    if let Err(message) = play(rc.clone()).await? {
                        let error = json!({ "code": "CUSTOM", "message": message });
                        let failed = json!({ "stepRunId": id, "error": error, "willRetry": false, "effect": "none" });
                        self.emit(rc, "step.failed", failed).await?;
                        return self.emit(rc, "run.failed", json!({ "error": error })).await;
                    }
                }
                NodeDef::Gate(node) => {
                    let request = self.id(IdPrefix::HumanInput);
                    let asked = json!({
                        "stepRunId": id, "requestId": request, "kind": "decision",
                        "question": node.question, "options": node.options, "context": {},
                    });
                    self.emit(rc, "human.requested", asked).await?;
                    let waiting = json!({ "stepRunId": id, "on": "human-input", "detail": request });
                    self.emit(rc, "step.waiting", waiting).await?;
                    return self
                        .emit(rc, "run.paused", json!({ "reason": "waiting for an answer" }))
                        .await;
                }
                NodeDef::Subworkflow(node) => self.child(rc, &id, &node.workflow).await?,
                NodeDef::End(_) => {
                    self.finish_step(rc, &id, json!({ "outcome": "success" })).await?;
                    return self.emit(rc, "run.completed", json!({ "outcome": "success" })).await;
                }
                _ => {}
            }
            self.finish_step(rc, &id, json!({})).await?;
            node_id = after(&node_id);
        }
    }

    async fn finish_step(&self, rc: &RunContext, id: &str, more: Json) -> Result<()> {
        let mut result = json!({ "artifactIds": [], "data": {} });
        result.as_object_mut().expect("an object").extend(object(more));
        self.emit(rc, "step.completed", json!({ "stepRunId": id, "result": result }))
            .await
    }

    async fn child(&self, rc: &Rc<RunContext>, step_run_id: &str, workflow: &str) -> Result<()> {
        let options = StartRunOptions {
            workflow_id: Some(workflow.to_owned()),
            workspace: Some(rc.workspace()),
            parent_run_id: Some(rc.id.clone()),
            parent_step_run_id: Some(step_run_id.to_owned()),
            ..StartRunOptions::default()
        };
        let generation = rc.generation.borrow().clone();
        let child = self.start_run(options, generation).await?;
        self.emit(
            rc,
            "child.spawned",
            json!({ "stepRunId": step_run_id, "childRunId": child }),
        )
        .await?;
        let status = Box::pin(self.run(&child)).await?.run.status;
        assert_eq!(status, RunStatus::Completed, "a child that this plays completes");
        let finished =
            json!({ "stepRunId": step_run_id, "childRunId": child, "status": "completed", "outcome": "success" });
        self.emit(rc, "child.finished", finished).await
    }

    async fn execute(&self, run_id: &str, recovery: bool) -> Result<RunState> {
        let state = self.get_state(run_id).await?;
        if is_terminal(&state) {
            return Ok(state);
        }
        let lease = self.lease(run_id, &self.holder).await?;
        let driven = async {
            let rc = self.context(run_id).await?;
            rc.lease.replace(Some(lease.clone()));
            let runtime = self.admission_execution.borrow().clone();
            rc.with_ownership(async || {
                prepare_admission_execution(&self.stores, &rc, runtime.as_deref(), recovery).await
            })
            .await?;
            self.drive(&rc).await?;
            Ok(rc.public_state())
        }
        .await;
        self.stores.leases.release(&lease).await?;
        driven
    }
}

#[async_trait(?Send)]
impl Orchestrator for Runs {
    fn stores(&self) -> &Rc<Stores> {
        &self.stores
    }
    fn clock(&self) -> &Rc<dyn Clock> {
        &self.clock
    }

    async fn validate_start_run(
        &self,
        options: &StartRunOptions,
        supplied: Option<Rc<GenerationMaterial>>,
    ) -> Result<ValidatedStart> {
        let generations = self.generations.borrow().clone();
        let generation = supplied.or_else(|| generations.map(|generations| generations.current()));
        let id = options.workflow_id.as_deref().expect("a workflow id");
        let loaded = match &generation {
            Some(generation) => generation.workflows.get(id)?.clone(),
            None => {
                let mut workflows = self.workflows.iter();
                workflows
                    .find(|workflow| workflow.id == id)
                    .expect("a workflow")
                    .clone()
            }
        };
        let definition = match &options.workflow_version {
            Some(version) => match self.stores.workflows.get(id, version).await? {
                Some(kept) => Arc::new(kept),
                None => loaded,
            },
            None => loaded,
        };
        if let Some(expected) = &options.expected_workflow_revision
            && *expected != workflow_revision(&definition)
        {
            return Err(OrreryError::new(ErrorCode::WorkflowInvalid, "the workflow changed"));
        }
        let supplied = options.vars.clone().unwrap_or_default();
        let inputs = validate_workflow_inputs(&definition.vars, definition.input_schema.as_ref(), &supplied);
        assert!(inputs.validation.ok, "{:?}", inputs.validation);
        Ok(ValidatedStart {
            definition,
            vars: inputs.vars,
            generation,
            git_ref_object: None,
        })
    }

    async fn start_run(&self, options: StartRunOptions, supplied: Option<Rc<GenerationMaterial>>) -> Result<String> {
        self.interrupted(Interrupt::Start)?;
        let ValidatedStart {
            definition,
            vars,
            generation,
            ..
        } = self.validate_start_run(&options, supplied).await?;
        let given = options.vars.clone().unwrap_or_default();
        let provenance = match &generation {
            Some(generation) => Some(launch_provenance(
                generation,
                &definition,
                &vars,
                &given,
                options.overrides.as_ref(),
                options.item_workflow_from_config,
            )?),
            None => None,
        };
        let reserved = options.checkpoint.as_ref().map(|checkpoint| checkpoint.run_id.clone());
        let run_id = options.admission_run_id.or(reserved);
        let run_id = run_id.unwrap_or_else(|| self.id(IdPrefix::Run));
        if self.has_log(&run_id).await? || self.stores.execution.get_inputs(&run_id).await?.is_some() {
            let message = "Reserved admission was already prepared; reconcile its original receipt";
            return Err(OrreryError::new(ErrorCode::RunState, message));
        }
        self.stores.workflows.put(&definition).await?;
        let inherited = match (&options.checkpoint, &options.parent_run_id) {
            (Some(checkpoint), _) => checkpoint.inputs.clone(),
            (None, Some(parent)) => self.stores.execution.get_inputs(parent).await?,
            (None, None) => None,
        };
        let vars: indexmap::IndexMap<String, Json> = vars.into_iter().collect();
        let nothing = AlsoProtect::default();
        let mut inputs = protect_execution_inputs(&run_id, &definition, &vars, inherited.as_ref(), nothing)?;
        let configured = generation
            .as_deref()
            .map(configured_generation_secrets)
            .unwrap_or_default();
        if !configured.is_empty()
            || options.actor.is_some()
            || options.parent_run_id.is_some()
            || generation.is_some()
            || options.checkpoint.is_some()
        {
            let (id, version) = (definition.id.clone(), definition.version.clone());
            let plain = || ExecutionInputs::new(Vec::new(), Vec::new(), run_id.clone(), id, version, vars.clone());
            let secrets = &mut inputs.get_or_insert_with(plain).secrets;
            secrets.extend(configured.into_iter().map(Json::String));
        }
        let execution_inputs_stored = inputs.is_some();
        if let Some(inputs) = inputs {
            self.stores.execution.put_inputs(inputs).await?;
        }
        self.interrupted(Interrupt::Append)?;
        let workspace = options
            .workspace
            .unwrap_or_else(|| Workspace::new("local".to_owned(), "/work".to_owned()));
        let created = RunCreated {
            actor: options.actor,
            provenance,
            execution_inputs_stored,
            workflow_stored: true,
            direct_admission_id: options.direct_admission_id,
            parent_run_id: options.parent_run_id,
            parent_step_run_id: options.parent_step_run_id,
            overrides: options.overrides,
            checkpoint: options.checkpoint.map(|checkpoint| checkpoint.seed),
            ..RunCreated::new(definition.id.clone(), definition.version.clone(), workspace, vars)
        };
        let created: orrery_run::model::EventDraft = created.into();
        self.stores.events.append(created.for_run(run_id.clone())).await?;
        Ok(run_id)
    }

    async fn run(&self, run_id: &str) -> Result<RunState> {
        self.execute(run_id, false).await
    }
    async fn resume(&self, run_id: &str) -> Result<RunState> {
        self.execute(run_id, true).await
    }

    async fn start_checkpoint_attempt(&self, options: CheckpointAttemptOptions) -> Result<String> {
        let holder = self.id(IdPrefix::Orchestrator);
        let lease = self.lease(&options.run_id, &holder).await?;
        let created = with_ownership(&*self.stores.leases, &lease, async || {
            self.attempt(&options, &holder).await
        })
        .await;
        self.stores.leases.release(&lease).await?;
        let created = created?;
        self.interrupted(Interrupt::Answer)?;
        Ok(created)
    }

    async fn retire_checkpoint_reservation(&self, source_run_id: &str, attempt_run_id: &str) -> Result<()> {
        let lease = self.lease(source_run_id, &self.id(IdPrefix::Orchestrator)).await?;
        let retired = with_ownership(&*self.stores.leases, &lease, async || {
            self.retire(source_run_id, attempt_run_id).await
        })
        .await;
        self.stores.leases.release(&lease).await?;
        retired
    }

    async fn get_state(&self, run_id: &str) -> Result<RunState> {
        let events = self.stores.events.read(run_id).await?;
        if events.is_empty() {
            return Err(OrreryError::new(
                ErrorCode::RunNotFound,
                format!("run {run_id} not found"),
            ));
        }
        reduce_run(&events)
    }
    async fn get_summary(&self, run_id: &str) -> Result<RunSummary> {
        Ok(run_summary(&self.get_state(run_id).await?))
    }

    async fn cancel(&self, _: &str, _: Option<String>, _: Option<MutationActor>, _: Option<CancelGuard>) -> Result<()> {
        unimplemented!("nothing here cancels")
    }
    async fn definition_for(&self, _: &str, _: &str, _: bool) -> Result<Arc<WorkflowDefinition>> {
        unimplemented!("nothing here asks for a definition")
    }
    fn hook_run(&self, _: &str) -> Option<HookAdmittingRun> {
        None
    }
    fn hook_generations(&self) -> Vec<Rc<GenerationMaterial>> {
        Vec::new()
    }
    fn peer_write_fence(&self, _: &str) -> Result<()> {
        Ok(())
    }
    async fn peer_run_holder(&self, _: &str) -> Result<PeerRunHolder> {
        Ok(PeerRunHolder::None)
    }
    async fn peer_run_status(&self, _: &str) -> Result<PeerRunStatus> {
        unimplemented!("there are no peers here")
    }
    async fn peer_artifact_visible(&self, _: &str, _: Option<&str>, _: Option<&str>) -> bool {
        unimplemented!("there are no peers here")
    }
}
