//! The orchestrator of orrery-engine, whose starts of runs a test can break and whose drives it can count.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_base::{Clock, OrreryError, Result};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::WorkflowRegistry;
use orrery_engine::orchestrator::{Orchestrator as Own, OrchestratorOptions};
use orrery_model::{MutationActor, RunState, RunSummary, WorkflowDefinition};
use orrery_run::generation::GenerationMaterial;
use orrery_run::model::AgentRegistry;
use orrery_run::orchestrator::*;
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::Stores;

/// How a start of a run goes wrong.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StartFault {
    Before,
    After,
    /// After the run, whose sensitive input `token` repeats the admission's id.
    AfterWithRepeatedCorrelation,
}

/// No workflow here has an agent.
struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("this test opens no agent"))
    }
}

pub struct Engine {
    pub own: Rc<Own>,
    /// What the next start of a run does.
    pub fault: Cell<Option<StartFault>>,
    /// The last run that a start left behind when it failed.
    pub stranded: RefCell<Option<String>>,
    /// How many runs were driven.
    pub driven: Cell<usize>,
}

impl Engine {
    pub fn new(stores: Stores, clock: Rc<dyn Clock>, workflows: Vec<WorkflowDefinition>) -> Rc<Self> {
        let mut registry = WorkflowRegistry::default();
        for workflow in workflows {
            registry.register(workflow);
        }
        let cwd = std::env::temp_dir();
        let provider = LocalWorkspaceProvider::new(cwd.to_str().expect("a path in UTF-8"));
        let own = Own::new(OrchestratorOptions {
            clock: Some(clock.clone()),
            workspace_provider: Some(Rc::new(provider)),
            ..OrchestratorOptions::new(
                stores,
                Rc::new(AgentRegistry::new(clock)),
                Rc::new(registry),
                Rc::new(TemplateRegistry::default()),
                Rc::new(NoAgents),
            )
        });
        Rc::new(Engine {
            own,
            fault: Cell::new(None),
            stranded: RefCell::default(),
            driven: Cell::new(0),
        })
    }

    pub fn workflows(&self) -> Vec<WorkflowDefinition> {
        self.own
            .workflows
            .list()
            .map(|own| WorkflowDefinition::clone(own))
            .collect()
    }

    pub async fn list_runs(&self) -> Vec<String> {
        self.stores().events.list_runs().await.unwrap()
    }
}

#[async_trait(?Send)]
impl Orchestrator for Engine {
    fn stores(&self) -> &Rc<Stores> {
        self.own.stores()
    }

    fn clock(&self) -> &Rc<dyn Clock> {
        self.own.clock()
    }

    async fn validate_start_run(
        &self,
        options: &StartRunOptions,
        supplied: Option<Rc<GenerationMaterial>>,
    ) -> Result<ValidatedStart> {
        self.own.validate_start_run(options, supplied).await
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
        let run_id = self.own.start_run(options, supplied).await?;
        if fault.is_some() {
            self.stranded.replace(Some(run_id));
            return Err(crash());
        }
        Ok(run_id)
    }

    async fn run(&self, run_id: &str) -> Result<RunState> {
        self.driven.set(self.driven.get() + 1);
        self.own.run(run_id).await
    }

    async fn resume(&self, run_id: &str) -> Result<RunState> {
        self.driven.set(self.driven.get() + 1);
        self.own.resume(run_id).await
    }

    async fn cancel(
        &self,
        run_id: &str,
        reason: Option<String>,
        actor: Option<MutationActor>,
        guard: Option<CancelGuard>,
    ) -> Result<()> {
        self.own.cancel(run_id, reason, actor, guard).await
    }

    async fn start_checkpoint_attempt(&self, options: CheckpointAttemptOptions) -> Result<String> {
        self.own.start_checkpoint_attempt(options).await
    }

    async fn retire_checkpoint_reservation(&self, source_run_id: &str, attempt_run_id: &str) -> Result<()> {
        let own = &self.own;
        own.retire_checkpoint_reservation(source_run_id, attempt_run_id).await
    }

    async fn get_state(&self, run_id: &str) -> Result<RunState> {
        self.own.get_state(run_id).await
    }

    async fn get_summary(&self, run_id: &str) -> Result<RunSummary> {
        self.own.get_summary(run_id).await
    }

    async fn definition_for(&self, workflow_id: &str, version: &str, stored: bool) -> Result<Arc<WorkflowDefinition>> {
        self.own.definition_for(workflow_id, version, stored).await
    }

    fn hook_run(&self, run_id: &str) -> Option<HookAdmittingRun> {
        self.own.hook_run(run_id)
    }

    fn hook_generations(&self) -> Vec<Rc<GenerationMaterial>> {
        self.own.hook_generations()
    }

    fn peer_write_fence(&self, run_id: &str) -> Result<()> {
        self.own.peer_write_fence(run_id)
    }

    async fn peer_run_holder(&self, run_id: &str) -> Result<PeerRunHolder> {
        self.own.peer_run_holder(run_id).await
    }

    async fn peer_run_status(&self, run_id: &str) -> Result<PeerRunStatus> {
        self.own.peer_run_status(run_id).await
    }

    async fn peer_artifact_visible(&self, artifact_id: &str, run_id: Option<&str>, viewer: Option<&str>) -> bool {
        self.own.peer_artifact_visible(artifact_id, run_id, viewer).await
    }
}
