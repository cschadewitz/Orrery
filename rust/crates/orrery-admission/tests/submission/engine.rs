//! The part of the orchestrator that an admission needs: checking a launch, writing `run.created`
//! with its private inputs, and ending the run.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_admission::configuration_generation::ConfigurationGenerations;
use orrery_admission::configuration_provenance::{configured_generation_secrets, launch_provenance};
use orrery_admission::program::request_admission_event::correlate_request_admission;
use orrery_base::{Clock, ErrorCode, OrreryError, Result};
use orrery_core::events::reduce_run;
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_core::workflow::workflow_revision;
use orrery_js::json::to_value;
use orrery_model::workflow_inputs::validate_workflow_inputs;
use orrery_model::{
    MutationActor, NodeDef, RunCancelled, RunCompleted, RunCreated, RunOutcome, RunStarted, RunState, RunSummary,
    WorkflowDefinition, Workspace,
};
use orrery_run::execution_inputs::{AlsoProtect, protect_execution_inputs};
use orrery_run::generation::GenerationMaterial;
use orrery_run::model::EventDraft;
use orrery_run::orchestrator::*;
use orrery_store::{ExecutionInputs, Stores};

/// How a start of a run goes wrong.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StartFault {
    Before,
    After,
    /// After the run, whose sensitive input `token` repeats the admission's id.
    AfterWithRepeatedCorrelation,
}

pub struct Engine {
    pub stores: Rc<Stores>,
    clock: Rc<dyn Clock>,
    workflows: RefCell<IndexMap<String, WorkflowDefinition>>,
    pub generations: RefCell<Option<Rc<ConfigurationGenerations>>>,
    /// What the next start of a run does.
    pub fault: Cell<Option<StartFault>>,
    /// The last run that a start left behind when it failed.
    pub stranded: RefCell<Option<String>>,
    /// How many runs were driven.
    pub driven: Cell<usize>,
}

impl Engine {
    pub fn new(stores: Rc<Stores>, clock: Rc<dyn Clock>) -> Self {
        Engine {
            stores,
            clock,
            workflows: RefCell::default(),
            generations: RefCell::default(),
            fault: Cell::new(None),
            stranded: RefCell::default(),
            driven: Cell::new(0),
        }
    }

    pub fn register(&self, workflow: WorkflowDefinition) {
        self.workflows.borrow_mut().insert(workflow.id.clone(), workflow);
    }

    pub fn workflows(&self) -> Vec<WorkflowDefinition> {
        self.workflows.borrow().values().cloned().collect()
    }

    pub async fn list_runs(&self) -> Vec<String> {
        self.stores.events.list_runs().await.unwrap()
    }

    async fn append(&self, run_id: &str, event: impl Into<EventDraft>) -> Result<()> {
        let event = event.into().for_run(run_id);
        self.stores.events.append(event).await.map(drop)
    }

    async fn create(&self, options: StartRunOptions, supplied: Option<Rc<GenerationMaterial>>) -> Result<String> {
        let current = || self.generations.borrow().as_ref().map(|own| own.current());
        let generation = supplied.or_else(current);
        let ValidatedStart { definition, vars, .. } = self.validate_start_run(&options, generation.clone()).await?;
        let run_id = options.admission_run_id.clone();
        let run_id = run_id.unwrap_or_else(|| new_id_at(IdPrefix::Run, self.clock.now().try_into().unwrap()));
        self.stores.workflows.put(&definition).await?;
        let own = |secrets| {
            let (id, version) = (definition.id.clone(), definition.version.clone());
            let vars = vars.clone().into_iter().collect();
            ExecutionInputs::new(vec![], secrets, run_id.clone(), id, version, vars)
        };
        let named = vars.clone().into_iter().collect();
        let protected = protect_execution_inputs(&run_id, &definition, &named, None, AlsoProtect::default())?;
        let mut inputs = protected.unwrap_or_else(|| own(vec![]));
        if let Some(generation) = &generation {
            let configured = configured_generation_secrets(generation);
            inputs.secrets.extend(configured.into_iter().map(Into::into));
        }
        self.stores.execution.put_inputs(inputs).await?;
        let supplied = options.vars.clone().unwrap_or_default();
        let overrides = options.overrides.as_ref();
        let provenance = generation
            .map(|generation| launch_provenance(&generation, &definition, &vars, &supplied, overrides, false))
            .transpose()?;
        let workspace = Workspace::new("local".to_owned(), "/work".to_owned());
        let created = RunCreated {
            actor: options.actor,
            provenance,
            request_id: options.request_id,
            overrides: options.overrides,
            coordinator: options.coordinator,
            workflow_stored: true,
            execution_inputs_stored: true,
            ..RunCreated::new(definition.id.clone(), definition.version.clone(), workspace, named)
        };
        let created = match &options.request_admission_id {
            Some(id) => correlate_request_admission(&run_id, created, id, &*self.stores.execution).await?,
            None => created,
        };
        self.append(&run_id, created).await?;
        Ok(run_id)
    }
}

#[async_trait(?Send)]
impl Orchestrator for Engine {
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
        let id = options.workflow_id.as_deref().expect("a workflow");
        let refused = |code, what: &str| OrreryError::new(code, format!("workflow '{id}' {what}"));
        let definition = self.workflows.borrow().get(id).cloned();
        let definition = definition.ok_or_else(|| refused(ErrorCode::WorkflowNotFound, "is unknown"))?;
        if options
            .workflow_version
            .as_ref()
            .is_some_and(|version| *version != definition.version)
        {
            return Err(refused(ErrorCode::WorkflowNotFound, "has no such version"));
        }
        let expected = options.expected_workflow_revision.as_ref();
        if expected.is_some_and(|expected| *expected != workflow_revision(&definition)) {
            return Err(refused(ErrorCode::RunState, "changed"));
        }
        let roles = options
            .overrides
            .as_ref()
            .and_then(|overrides| overrides.roles.as_ref());
        if roles.is_some_and(|roles| !roles.is_empty()) {
            return Err(refused(
                ErrorCode::ConfigInvalid,
                "is given an agent this daemon does not have",
            ));
        }
        let vars = options.vars.clone().unwrap_or_default();
        let inputs = validate_workflow_inputs(&definition.vars, definition.input_schema.as_ref(), &vars);
        if !inputs.validation.ok {
            return Err(refused(ErrorCode::WorkflowInputInvalid, "inputs are invalid"));
        }
        Ok(ValidatedStart {
            definition: Arc::new(definition),
            vars: inputs.vars,
            generation: supplied,
            git_ref_object: None,
        })
    }

    async fn start_run(
        &self,
        mut options: StartRunOptions,
        supplied: Option<Rc<GenerationMaterial>>,
    ) -> Result<String> {
        let fault = self.fault.take();
        let crash = || OrreryError::plain("secret failure details");
        if fault == Some(StartFault::Before) {
            return Err(crash());
        }
        if fault == Some(StartFault::AfterWithRepeatedCorrelation) {
            let id = options.request_admission_id.clone().expect("an admission");
            options.vars.as_mut().expect("vars").insert("token".into(), id.into());
        }
        let run_id = self.create(options, supplied).await?;
        if fault.is_some() {
            self.stranded.replace(Some(run_id));
            return Err(crash());
        }
        Ok(run_id)
    }

    async fn run(&self, run_id: &str) -> Result<RunState> {
        self.driven.set(self.driven.get() + 1);
        let state = self.get_state(run_id).await?;
        let workflow = self
            .definition_for(&state.run.workflow_id, &state.run.workflow_version, true)
            .await?;
        let failure = |node: &NodeDef| to_value(node)["outcome"] == "failure";
        let failed = workflow.nodes.values().any(failure);
        self.append(run_id, RunStarted {}).await?;
        let outcome = if failed {
            RunOutcome::Failure
        } else {
            RunOutcome::Success
        };
        self.append(run_id, RunCompleted::new(outcome)).await?;
        self.get_state(run_id).await
    }

    async fn resume(&self, run_id: &str) -> Result<RunState> {
        self.run(run_id).await
    }

    async fn cancel(
        &self,
        run_id: &str,
        reason: Option<String>,
        actor: Option<MutationActor>,
        _: Option<CancelGuard>,
    ) -> Result<()> {
        let cancelled = RunCancelled {
            reason,
            actor,
            command_id: None,
        };
        self.append(run_id, cancelled).await
    }

    async fn get_state(&self, run_id: &str) -> Result<RunState> {
        reduce_run(&self.stores.events.read(run_id).await?)
    }

    async fn definition_for(&self, workflow_id: &str, version: &str, _: bool) -> Result<Arc<WorkflowDefinition>> {
        let stored = self.stores.workflows.get(workflow_id, version).await?;
        Ok(Arc::new(stored.expect("the definition of a run that started")))
    }

    async fn start_checkpoint_attempt(&self, _: CheckpointAttemptOptions) -> Result<String> {
        unimplemented!()
    }
    async fn retire_checkpoint_reservation(&self, _: &str, _: &str) -> Result<()> {
        unimplemented!()
    }
    async fn get_summary(&self, _: &str) -> Result<RunSummary> {
        unimplemented!()
    }
    fn hook_run(&self, _: &str) -> Option<HookAdmittingRun> {
        unimplemented!()
    }
    fn hook_generations(&self) -> Vec<Rc<GenerationMaterial>> {
        unimplemented!()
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
