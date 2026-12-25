//! An orchestrator that drives runs. Everything it reads comes from the engine's own orchestrator;
//! what that one does not do yet (starting, driving, answering and ending a run) is done here as
//! packages/engine/src/orchestrator.ts does it, for a graph of steps without retries and child steps.

mod control;
pub mod drive;
mod recovery;
mod step;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use async_trait::async_trait;
use orrery_admission::admission_execution::AdmissionExecutionRuntime;
use orrery_admission::checkpoint_attempt::resume_blocked;
use orrery_admission::configuration_provenance::{configured_generation_secrets, launch_provenance};
use orrery_base::{Clock, ErrorCode, Json, OrreryError, Promise, Result, json};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_core::events::reduce_run;
use orrery_core::ids::{IdPrefix, new_id};
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::{parse_workflow, workflow_revision};
use orrery_engine::orchestrator::{Orchestrator as Engine, OrchestratorOptions};
use orrery_model::{
    HumanInputRequest, MutationActor, OrreryEvent, OrreryEventPayload, Request, RunCreated, RunState, RunSummary,
    WorkflowDefinition,
};
use orrery_run::execution_inputs::{AlsoProtect, protect_execution_inputs};
use orrery_run::generation::GenerationMaterial;
use orrery_run::model::{AgentRegistry, EventDraft, WorkflowRegistry};
use orrery_run::orchestrator::*;
use orrery_run::run_context::RunContext;
use orrery_run::workspace::ProvisionInput;
use orrery_store::{EventRange, ExecutionInputs, Stores, execution_events, unavailable};

use super::seam::Seam;

/// Opens no session.
pub struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("this test opens no agent"))
    }
}

pub fn workflow(text: &str) -> WorkflowDefinition {
    parse_workflow(text, "<inline>").unwrap()
}

/// An orchestrator's options over these stores and workflows, with no agents.
pub fn options(stores: Stores, workflows: impl IntoIterator<Item = WorkflowDefinition>) -> OrchestratorOptions {
    let mut registry = WorkflowRegistry::default();
    for workflow in workflows {
        registry.register(workflow);
    }
    let clock = orrery_base::system_clock();
    OrchestratorOptions::new(
        stores,
        Rc::new(AgentRegistry::new(clock)),
        Rc::new(registry),
        Rc::new(TemplateRegistry::default()),
        Rc::new(NoAgents),
    )
}

pub struct Runs {
    this: Weak<Runs>,
    pub engine: Rc<Engine>,
    /// `orchestrator.admissionExecution`.
    pub admission_execution: RefCell<Option<Rc<dyn AdmissionExecutionRuntime>>>,
    /// `getSummary`, which a continuation asks once it has reserved its run.
    pub summary: Seam<String, RunSummary>,
    /// `cancel`, called with the run.
    pub cancelled: Seam<String, ()>,
    /// `resume`, called with the run.
    pub resumed: Seam<String, RunState>,
    /// `run`, called with the run.
    pub driven: Seam<String, RunState>,
    /// `answer`, called with the request.
    pub answered: Seam<String, HumanInputRequest>,
    /// `startRun`, called with the run that the start is reserved for.
    pub started: Seam<Option<String>, String>,
    /// Runs that were started here.
    pub starts: Cell<usize>,
    /// How often `definitionFor` was asked.
    pub defined: Cell<usize>,
    running: RefCell<HashMap<String, Promise<Result<RunState>>>>,
    live: RefCell<HashMap<String, Rc<RunContext>>>,
}

impl Runs {
    pub fn new(options: OrchestratorOptions) -> Rc<Self> {
        let engine = Engine::new(options);
        Rc::new_cyclic(|this| Runs {
            this: this.clone(),
            engine,
            admission_execution: RefCell::default(),
            summary: Seam::default(),
            cancelled: Seam::default(),
            resumed: Seam::default(),
            driven: Seam::default(),
            answered: Seam::default(),
            started: Seam::default(),
            starts: Cell::default(),
            defined: Cell::default(),
            running: RefCell::default(),
            live: RefCell::default(),
        })
    }

    fn own(&self) -> Rc<Self> {
        self.this.upgrade().unwrap()
    }

    /// `attachedExecutionCount`.
    pub fn attached(&self) -> usize {
        self.running.borrow().len()
    }

    /// `events(runId)`.
    pub async fn log(&self, run_id: &str) -> Vec<OrreryEvent> {
        self.stores().events.read(run_id).await.unwrap()
    }

    /// `startRun` of a workflow by id, for an actor.
    pub async fn start(&self, workflow_id: &str, actor: Option<MutationActor>) -> Result<String> {
        let options = StartRunOptions {
            workflow_id: Some(workflow_id.to_owned()),
            actor,
            ..StartRunOptions::default()
        };
        self.start_run(options, None).await
    }

    /// `executionState`: the run with what is kept from a reader.
    async fn execution_state(&self, run_id: &str) -> Result<RunState> {
        let events = self.stores().events.read(run_id).await?;
        reduce_run(&execution_events(events, &*self.stores().execution).await?)
    }

    async fn first_event(&self, run_id: &str) -> Result<Option<OrreryEvent>> {
        let range = EventRange {
            limit: Some(1),
            ..EventRange::default()
        };
        Ok(self.stores().events.read_range(run_id, range).await?.into_iter().next())
    }

    /// The associations of a new run, which must be there before anything of it is written.
    async fn check_associations(&self, options: &StartRunOptions) -> Result<()> {
        let refused = |what: &str| OrreryError::new(ErrorCode::RunState, what);
        if let Some(id) = &options.request_id
            && self.stores().requests.get(id).await?.is_none()
        {
            return Err(refused("associated Request is unavailable"));
        }
        if let Some(id) = &options.work_item_id
            && self.stores().work_items.get(id).await?.is_none()
        {
            return Err(refused("associated work item is unavailable"));
        }
        Ok(())
    }

    /// The private record of the launch, which every authenticated run has.
    async fn protect(
        &self,
        run_id: &str,
        launch: &ValidatedStart,
        options: &StartRunOptions,
        parent: Option<ExecutionInputs>,
    ) -> Result<bool> {
        let definition = &launch.definition;
        let vars = launch.vars.clone().into_iter().collect();
        let also = AlsoProtect {
            names: options.sensitive_vars.as_deref().unwrap_or_default(),
            values: options.protected_values.as_deref().unwrap_or_default(),
        };
        let mut inputs = protect_execution_inputs(run_id, definition, &vars, parent.as_ref(), also)?;
        let configured = launch.generation.as_deref().map(configured_generation_secrets);
        let configured = configured.unwrap_or_default();
        let authenticated = options.actor.is_some() || options.parent_run_id.is_some() || launch.generation.is_some();
        let private = authenticated || options.checkpoint.is_some() || !configured.is_empty();
        if inputs.is_none() && private {
            let (id, version) = (definition.id.clone(), definition.version.clone());
            let none = (Vec::new(), Vec::new());
            inputs = Some(ExecutionInputs::new(
                none.0,
                none.1,
                run_id.to_owned(),
                id,
                version,
                vars,
            ));
        }
        let Some(mut inputs) = inputs else { return Ok(false) };
        inputs.secrets.extend(configured.into_iter().map(Into::into));
        self.stores().execution.put_inputs(inputs).await?;
        Ok(true)
    }

    /// `startRun`.
    async fn create(&self, options: StartRunOptions, supplied: Option<Rc<GenerationMaterial>>) -> Result<String> {
        self.check_associations(&options).await?;
        let launch = self.validate_start_run(&options, supplied).await?;
        let definition = &launch.definition;
        let given = options.vars.clone().unwrap_or_default();
        let provenance = match &launch.generation {
            Some(generation) => {
                let from_config = options.item_workflow_from_config;
                let overrides = options.overrides.as_ref();
                Some(launch_provenance(
                    generation,
                    definition,
                    &launch.vars,
                    &given,
                    overrides,
                    from_config,
                )?)
            }
            None => None,
        };
        if let Some(generation) = &launch.generation {
            let generations = self.engine.generations.get().ok_or_else(unavailable)?;
            generations.restore(&generation.snapshot.id).await?;
        }
        let execution = &self.stores().execution;
        let named = options.checkpoint.as_ref().map(|checkpoint| checkpoint.run_id.clone());
        let run_id = options.admission_run_id.clone().or(named);
        let run_id = run_id.unwrap_or_else(|| new_id(IdPrefix::Run));
        let taken = self.first_event(&run_id).await?.is_some() || execution.get_inputs(&run_id).await?.is_some();
        if options.admission_run_id.is_some() && taken {
            let message = "Reserved admission was already prepared; reconcile its original receipt";
            return Err(OrreryError::new(ErrorCode::RunState, message));
        }
        let parent = match (&options.checkpoint, &options.parent_run_id) {
            (Some(checkpoint), _) => checkpoint.inputs.clone(),
            (None, Some(parent)) => execution.get_inputs(parent).await?,
            (None, None) => None,
        };
        self.stores().workflows.put(definition).await?;
        let protected = self.protect(&run_id, &launch, &options, parent).await?;
        let provider = self.engine.workspace_provider.get();
        let workspace = match options.workspace.clone() {
            Some(workspace) => workspace,
            None => {
                let input = ProvisionInput {
                    run_id: run_id.clone(),
                    workflow_id: definition.id.clone(),
                    ..ProvisionInput::default()
                };
                provider.provision(input).await?
            }
        };
        let (id, version) = (definition.id.clone(), definition.version.clone());
        let created = RunCreated {
            actor: options.actor,
            provenance,
            execution_inputs_stored: protected,
            request_id: options.request_id,
            request_admission_id: options.request_admission_id,
            direct_admission_id: options.direct_admission_id,
            work_item_id: options.work_item_id,
            parent_run_id: options.parent_run_id,
            parent_step_run_id: options.parent_step_run_id,
            overrides: options.overrides,
            origin: options.origin,
            coordinator: options.coordinator,
            workflow_stored: true,
            checkpoint: options.checkpoint.map(|checkpoint| checkpoint.seed),
            ..RunCreated::new(id, version, workspace, launch.vars.into_iter().collect())
        };
        let created = EventDraft::from(created).for_run(&run_id);
        self.stores().events.append(created).await?;
        self.starts.set(self.starts.get() + 1);
        Ok(run_id)
    }
}

#[async_trait(?Send)]
impl Orchestrator for Runs {
    fn stores(&self) -> &Rc<Stores> {
        self.engine.stores()
    }
    fn clock(&self) -> &Rc<dyn Clock> {
        self.engine.clock()
    }

    async fn validate_start_run(
        &self,
        options: &StartRunOptions,
        supplied: Option<Rc<GenerationMaterial>>,
    ) -> Result<ValidatedStart> {
        let correlated = options.request_id.is_some() && options.actor.is_some() && options.parent_run_id.is_none();
        if options.request_admission_id.is_some() && !correlated {
            let message = "request admission correlation is unavailable";
            return Err(OrreryError::new(ErrorCode::RunState, message));
        }
        let generation = supplied.or_else(|| self.engine.generations.get().map(|generations| generations.current()));
        let workflows = generation.as_ref().map(|generation| generation.workflows.clone());
        let id = options.workflow_id.as_deref().unwrap();
        let version = options.workflow_version.as_deref();
        let definition = self.engine.select_definition(id, version, workflows).await?;
        let expected = options.expected_workflow_revision.as_ref();
        if expected.is_some_and(|expected| *expected != workflow_revision(&definition)) {
            let message = format!(
                "workflow '{}' changed since its inputs were validated; validate them again before starting",
                definition.id
            );
            return Err(OrreryError::new(ErrorCode::WorkflowInvalid, message));
        }
        let supplied = options.vars.clone().unwrap_or_default();
        let schema = definition.input_schema.as_ref();
        let inputs = orrery_model::workflow_inputs::validate_workflow_inputs(&definition.vars, schema, &supplied);
        if !inputs.validation.ok {
            let message = format!("workflow '{}' inputs are invalid", definition.id);
            return Err(OrreryError::new(ErrorCode::WorkflowInputInvalid, message));
        }
        Ok(ValidatedStart {
            definition,
            vars: inputs.vars,
            generation,
            git_ref_object: None,
        })
    }

    async fn start_run(&self, options: StartRunOptions, supplied: Option<Rc<GenerationMaterial>>) -> Result<String> {
        let (own, reserved) = (self.own(), options.admission_run_id.clone());
        let create = async move { own.create(options, supplied).await };
        self.started.call(reserved, create).await
    }

    async fn run(&self, run_id: &str) -> Result<RunState> {
        let (own, id) = (self.own(), run_id.to_owned());
        let run = async move { own.attachment(&id, false)?.await };
        self.driven.call(run_id.to_owned(), run).await
    }

    /// Parents pause when a child pauses, so the topmost paused ancestor is driven again.
    async fn resume(&self, run_id: &str) -> Result<RunState> {
        let (own, id) = (self.own(), run_id.to_owned());
        let resume = async move {
            resume_blocked(own.stores(), &id).await?;
            let mut id = id;
            while let Some(parent) = own.execution_state(&id).await?.run.parent_run_id {
                if own.execution_state(&parent).await?.run.status != orrery_model::RunStatus::Paused {
                    break;
                }
                id = parent;
            }
            own.attachment(&id, true)?.await
        };
        self.resumed.call(run_id.to_owned(), resume).await
    }

    async fn cancel(
        &self,
        run_id: &str,
        reason: Option<String>,
        actor: Option<MutationActor>,
        guard: Option<CancelGuard>,
    ) -> Result<()> {
        let (own, id) = (self.own(), run_id.to_owned());
        let cancel = async move { own.end(&id, reason, actor, guard).await };
        self.cancelled.call(run_id.to_owned(), cancel).await
    }

    async fn start_checkpoint_attempt(&self, options: CheckpointAttemptOptions) -> Result<String> {
        self.checkpoint_attempt(options).await
    }
    async fn retire_checkpoint_reservation(&self, source_run_id: &str, attempt_run_id: &str) -> Result<()> {
        self.retired_reservation(source_run_id, attempt_run_id).await
    }

    async fn get_state(&self, run_id: &str) -> Result<RunState> {
        self.engine.get_state(run_id).await
    }
    async fn get_summary(&self, run_id: &str) -> Result<RunSummary> {
        let (engine, id) = (self.engine.clone(), run_id.to_owned());
        let summary = async move { engine.get_summary(&id).await };
        self.summary.call(run_id.to_owned(), summary).await
    }
    async fn definition_for(&self, workflow_id: &str, version: &str, stored: bool) -> Result<Arc<WorkflowDefinition>> {
        self.defined.set(self.defined.get() + 1);
        self.engine.definition_for(workflow_id, version, stored).await
    }

    fn hook_run(&self, run_id: &str) -> Option<HookAdmittingRun> {
        self.engine.hook_run(run_id)
    }
    fn hook_generations(&self) -> Vec<Rc<GenerationMaterial>> {
        self.engine.hook_generations()
    }
    fn peer_write_fence(&self, _: &str) -> Result<()> {
        unimplemented!()
    }
    async fn peer_run_holder(&self, _: &str) -> Result<PeerRunHolder> {
        unimplemented!()
    }
    async fn peer_run_status(&self, _: &str) -> Result<PeerRunStatus> {
        unimplemented!()
    }
    async fn peer_artifact_visible(&self, _: &str, _: Option<&str>, _: Option<&str>) -> bool {
        unimplemented!()
    }
}

/// Whether the event is the start of a run.
pub fn created_of(event: &OrreryEvent) -> Option<&RunCreated> {
    match &event.payload {
        OrreryEventPayload::RunCreated(created) => Some(created),
        _ => None,
    }
}

/// A Request with nothing but an id.
pub fn request(id: &str) -> Request {
    let request = json!({
        "id": id, "title": "Task", "body": "", "source": { "kind": "manual" }, "status": "new", "labels": [],
        "createdAt": "now", "updatedAt": "now",
    });
    orrery_js::json::from_value(request).unwrap()
}

/// The events of one type, as JSON.
pub fn of_type(log: &[OrreryEvent], kind: &str) -> Vec<Json> {
    let events = log.iter().map(orrery_js::json::to_value);
    events.filter(|event| event["type"] == kind).collect()
}
