//! The orchestrator of orrery-engine, with places where a test steps into a call: `vi.spyOn(orchestrator, …)`.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_base::{Clock, Json, OrreryError, Result, json, system_clock};
use orrery_contracts::agents::{AgentRegistryConfig, AgentSession, OpenSessionOptions};
use orrery_core::config::parse_orrery_config;
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::parse_workflow;
use orrery_engine::orchestrator::{Orchestrator as Engine, OrchestratorOptions};
use orrery_model::*;
use orrery_run::generation::{GenerationMaterial, Generations};
use orrery_run::live_input::{ExecutionActivity, LiveExecution};
use orrery_run::live_sessions::LiveSessions;
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_run::orchestrator::*;
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::Stores;

use super::seam::Seam;

/// Opens no session.
struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("this test opens no agent"))
    }
}

pub fn workflow(text: &str) -> WorkflowDefinition {
    parse_workflow(text, "<inline>").unwrap()
}

/// An orchestrator's options over these stores and workflows. The agents that the workflows name have to
/// ask before each call; no session of one opens before a test sets the factory.
pub fn options(stores: Stores, workflows: impl IntoIterator<Item = WorkflowDefinition>) -> OrchestratorOptions {
    let mut registry = WorkflowRegistry::default();
    for workflow in workflows {
        registry.register(workflow);
    }
    let agent = |id| json!({ "id": id, "command": "unused", "permissions": { "default": "ask" } });
    let agents: Vec<Json> = ["builder", "claude", "worker"].map(agent).to_vec();
    let config = json!({ "agents": agents });
    let config = parse_orrery_config(&config).unwrap();
    let config = AgentRegistryConfig {
        hosts: config.hosts,
        agents: config.agents,
        ..AgentRegistryConfig::default()
    };
    let agents = AgentRegistry::from_config(config, system_clock(), None, orrery_hosts::create_host);
    let mut options = OrchestratorOptions::new(
        stores,
        Rc::new(agents.unwrap()),
        Rc::new(registry),
        Rc::new(TemplateRegistry::default()),
        Rc::new(NoAgents),
    );
    options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new("/tmp")));
    options
}

pub struct Runs {
    pub engine: Rc<Engine>,
    /// `cancel`, called with the run.
    pub cancelled: Seam<String, ()>,
    /// `resume`, called with the run.
    pub resumed: Seam<String, RunState>,
    /// `run`, called with the run.
    pub driven: Seam<String, RunState>,
    /// `answer`, called with the request.
    pub answered: Seam<String, HumanInputRequest>,
    /// How often `definitionFor` was asked.
    pub defined: Cell<usize>,
}

impl Runs {
    pub fn new(options: OrchestratorOptions) -> Rc<Self> {
        Rc::new(Runs {
            engine: Engine::new(options),
            cancelled: Seam::default(),
            resumed: Seam::default(),
            driven: Seam::default(),
            answered: Seam::default(),
            defined: Cell::default(),
        })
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
        self.engine.validate_start_run(options, supplied).await
    }

    async fn start_run(&self, options: StartRunOptions, supplied: Option<Rc<GenerationMaterial>>) -> Result<String> {
        self.engine.start_run(options, supplied).await
    }

    async fn run(&self, run_id: &str) -> Result<RunState> {
        let (engine, id) = (self.engine.clone(), run_id.to_owned());
        let run = async move { engine.run(&id).await };
        self.driven.call(run_id.to_owned(), run).await
    }

    async fn resume(&self, run_id: &str) -> Result<RunState> {
        let (engine, id) = (self.engine.clone(), run_id.to_owned());
        let resume = async move { engine.resume(&id).await };
        self.resumed.call(run_id.to_owned(), resume).await
    }

    async fn cancel(
        &self,
        run_id: &str,
        reason: Option<String>,
        actor: Option<MutationActor>,
        guard: Option<CancelGuard>,
    ) -> Result<()> {
        let (engine, id) = (self.engine.clone(), run_id.to_owned());
        let cancel = async move { engine.cancel(&id, reason, actor, guard).await };
        self.cancelled.call(run_id.to_owned(), cancel).await
    }

    async fn start_checkpoint_attempt(&self, options: CheckpointAttemptOptions) -> Result<String> {
        self.engine.start_checkpoint_attempt(options).await
    }

    async fn retire_checkpoint_reservation(&self, source_run_id: &str, attempt_run_id: &str) -> Result<()> {
        let engine = &self.engine;
        engine
            .retire_checkpoint_reservation(source_run_id, attempt_run_id)
            .await
    }

    async fn get_state(&self, run_id: &str) -> Result<RunState> {
        self.engine.get_state(run_id).await
    }

    async fn get_summary(&self, run_id: &str) -> Result<RunSummary> {
        self.engine.get_summary(run_id).await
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

    fn peer_write_fence(&self, run_id: &str) -> Result<()> {
        self.engine.peer_write_fence(run_id)
    }

    async fn peer_run_holder(&self, run_id: &str) -> Result<PeerRunHolder> {
        self.engine.peer_run_holder(run_id).await
    }

    async fn peer_run_status(&self, run_id: &str) -> Result<PeerRunStatus> {
        self.engine.peer_run_status(run_id).await
    }

    async fn peer_artifact_visible(&self, artifact_id: &str, run_id: Option<&str>, viewer: Option<&str>) -> bool {
        self.engine.peer_artifact_visible(artifact_id, run_id, viewer).await
    }
}

#[async_trait(?Send)]
impl OrchestratorControl for Runs {
    fn halt(&self) {
        self.engine.halt();
    }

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
        let (engine, request_id) = (self.engine.clone(), input.request_id.clone());
        let accept = async move { engine.answer(input).await };
        self.answered.call(request_id, accept).await
    }

    async fn review_effect(
        &self,
        run_id: &str,
        step_run_id: &str,
        decision: EffectReviewDecision,
        options: ReviewOptions,
    ) -> Result<RunState> {
        self.engine.review_effect(run_id, step_run_id, decision, options).await
    }

    async fn restore_files(
        &self,
        run_id: &str,
        step_run_id: &str,
        options: RestoreFilesOptions,
    ) -> Result<RestoredFiles> {
        self.engine.restore_files(run_id, step_run_id, options).await
    }

    async fn list_claims(&self, run_id: Option<&str>) -> Result<Vec<HeldClaim>> {
        self.engine.list_claims(run_id).await
    }

    async fn release_claim(&self, work_item_id: &str, force: bool) -> Result<HeldClaim> {
        self.engine.release_claim(work_item_id, force).await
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
        self.engine.attach_continuation(run_id, before_execute).await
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
