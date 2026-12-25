//! The engine for what needs one that attaches continuations, which the ported one does not yet: it
//! refuses `attachContinuation`, and does everything else itself. It goes once `ContinuationRuns` is
//! implemented by `orrery_engine::orchestrator::Orchestrator`.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_base::{Clock, ErrorCode, OrreryError, Result};
use orrery_control::execution_runtime::RuntimeOrchestrator;
use orrery_engine::orchestrator::Orchestrator as Engine;
use orrery_model::{EffectReviewDecision, HumanInputRequest, MutationActor, RunState, RunSummary, WorkflowDefinition};
use orrery_run::generation::{GenerationMaterial, Generations};
use orrery_run::live_input::{ExecutionActivity, LiveExecution};
use orrery_run::live_sessions::LiveSessions;
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_run::orchestrator::*;
use orrery_store::Stores;

pub struct AttachingEngine {
    own: Rc<Engine>,
    asked: Cell<usize>,
}

impl AttachingEngine {
    pub fn new(own: Rc<Engine>) -> Rc<Self> {
        Rc::new(AttachingEngine {
            own,
            asked: Cell::new(0),
        })
    }

    /// How often it was asked to go on with a run under a continuation.
    pub fn asked(&self) -> usize {
        self.asked.get()
    }
}

#[async_trait(?Send)]
impl ContinuationRuns for AttachingEngine {
    async fn attach_continuation(&self, _: &str, _: BeforeExecute) -> Result<ContinuationAttachment> {
        self.asked.set(self.asked.get() + 1);
        let message = "the engine does not attach continuations yet";
        Err(OrreryError::new(ErrorCode::NotSupported, message))
    }
}

impl RuntimeOrchestrator for AttachingEngine {
    fn attached_execution_count(&self) -> usize {
        self.own.attached_execution_count()
    }
    fn lease_activity_count(&self) -> usize {
        self.own.lease_activity_count()
    }
}

#[async_trait(?Send)]
impl Orchestrator for AttachingEngine {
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
    async fn start_run(&self, options: StartRunOptions, supplied: Option<Rc<GenerationMaterial>>) -> Result<String> {
        self.own.start_run(options, supplied).await
    }
    async fn run(&self, run_id: &str) -> Result<RunState> {
        self.own.run(run_id).await
    }
    async fn resume(&self, run_id: &str) -> Result<RunState> {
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
        self.own
            .retire_checkpoint_reservation(source_run_id, attempt_run_id)
            .await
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
    async fn peer_artifact_visible(
        &self,
        artifact_id: &str,
        run_id: Option<&str>,
        viewer_run_id: Option<&str>,
    ) -> bool {
        self.own.peer_artifact_visible(artifact_id, run_id, viewer_run_id).await
    }
}

#[async_trait(?Send)]
impl OrchestratorControl for AttachingEngine {
    fn lease_holder(&self) -> &str {
        self.own.lease_holder()
    }
    fn live_input(&self) -> Option<Rc<dyn LiveExecution>> {
        OrchestratorControl::live_input(&*self.own)
    }
    fn live_sessions(&self) -> &Rc<LiveSessions> {
        self.own.live_sessions()
    }
    fn generations(&self) -> Option<Rc<dyn Generations>> {
        OrchestratorControl::generations(&*self.own)
    }
    fn agents(&self) -> Rc<AgentRegistry> {
        OrchestratorControl::agents(&*self.own)
    }
    fn workflows(&self) -> Rc<WorkflowRegistry> {
        OrchestratorControl::workflows(&*self.own)
    }
    fn resolve_definition(&self, workflow_id: &str) -> Result<Arc<WorkflowDefinition>> {
        self.own.resolve_definition(workflow_id)
    }
    fn runtime_activity(&self) -> Option<Rc<dyn ExecutionActivity>> {
        OrchestratorControl::runtime_activity(&*self.own)
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        self.own.list_runs().await
    }
    async fn list_run_summaries(&self) -> Result<Vec<RunSummary>> {
        self.own.list_run_summaries().await
    }
    async fn pending_inputs(
        &self,
        run_id: Option<&str>,
        include: Option<IncludeRun>,
    ) -> Result<Vec<HumanInputRequest>> {
        self.own.pending_inputs(run_id, include).await
    }
    async fn answer(&self, input: AnswerInput) -> Result<HumanInputRequest> {
        self.own.answer(input).await
    }
    async fn review_effect(
        &self,
        run_id: &str,
        step_run_id: &str,
        decision: EffectReviewDecision,
        options: ReviewOptions,
    ) -> Result<RunState> {
        self.own.review_effect(run_id, step_run_id, decision, options).await
    }
    async fn restore_files(
        &self,
        run_id: &str,
        step_run_id: &str,
        options: RestoreFilesOptions,
    ) -> Result<RestoredFiles> {
        self.own.restore_files(run_id, step_run_id, options).await
    }
    async fn list_claims(&self, run_id: Option<&str>) -> Result<Vec<HeldClaim>> {
        self.own.list_claims(run_id).await
    }
    async fn release_claim(&self, work_item_id: &str, force: bool) -> Result<HeldClaim> {
        self.own.release_claim(work_item_id, force).await
    }
    async fn list_leases(&self) -> Result<Vec<HeldRunLease>> {
        self.own.list_leases().await
    }
    async fn break_lease(&self, run_id: &str, force: bool, descendants: bool) -> Result<Vec<HeldRunLease>> {
        self.own.break_lease(run_id, force, descendants).await
    }
}
