//! The orchestrator as the crates below orrery-engine know it, with the types its callers pass.
//! From packages/engine/src/orchestrator.ts.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Clock, ErrorCode, Json, JsonObject, LocalBoxFuture, OrreryError, Result};

use crate::generation::GenerationMaterial;
use crate::model::{
    AgentSession, CapabilityScope, ExecutionInputs, GitRefAllowance, HumanInputRequest, Lease, MutationActor,
    OpenSessionOptions, RemoteDaemonSpec, ReviewConfig, RunCheckpoint, RunCollaboration, RunCoordinator, RunOrigin,
    RunOverrides, RunState, RunSummary, Stores, WorkItemClaim, WorkflowDefinition, WorkflowGraph, Workspace,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Incoming {
    Delegation,
}

/// The run a session is opened for.
#[derive(Clone)]
pub struct SessionOrigin {
    pub run_id: String,
    pub generation_id: Option<String>,
    pub remotes: Option<Vec<RemoteDaemonSpec>>,
    pub pool: Option<String>,
    /// Fails when the pool member picked for the session may no longer be used.
    pub check_pick: Option<Rc<dyn Fn() -> Result<()>>>,
    pub review: Option<ReviewConfig>,
    pub incoming: Option<Incoming>,
    pub signal: Option<AbortSignal>,
}

/// Opens an agent session, whichever driver runs the agent.
#[async_trait(?Send)]
pub trait SessionFactory {
    async fn open(&self, options: OpenSessionOptions, origin: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>>;
}

/// Attached to an error by `session_cancelled_before_open`: no agent was started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CancelledBeforeOpen;

pub fn session_cancelled_before_open(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::Cancelled, message).attach(CancelledBeforeOpen)
}

/// A run being admitted or driven, as hooks see it.
#[derive(Clone)]
pub struct HookAdmittingRun {
    pub definition: Rc<WorkflowDefinition>,
    pub generation: Option<Rc<GenerationMaterial>>,
    pub parent_run_id: Option<String>,
    pub redact_secrets: Rc<dyn Fn(Json) -> Json>,
}

#[derive(Clone)]
pub struct InlineWorkflow {
    pub graph: Rc<WorkflowGraph>,
    pub id: String,
    pub version: Option<String>,
    pub capabilities: Option<CapabilityScope>,
}

#[derive(Clone)]
pub struct StartCheckpoint {
    pub run_id: String,
    pub seed: RunCheckpoint,
    pub inputs: Option<ExecutionInputs>,
}

#[derive(Clone, Default)]
pub struct StartRunOptions {
    pub request_admission_id: Option<String>,
    pub admission_run_id: Option<String>,
    pub direct_admission_id: Option<String>,
    pub actor: Option<MutationActor>,
    pub workflow_id: Option<String>,
    pub inline: Option<InlineWorkflow>,
    pub vars: Option<JsonObject>,
    /// `itemWorkflowSource: "config.program.itemWorkflow"`.
    pub item_workflow_from_config: bool,
    pub workspace: Option<Workspace>,
    pub request_id: Option<String>,
    pub work_item_id: Option<String>,
    pub parent_run_id: Option<String>,
    pub parent_step_run_id: Option<String>,
    pub origin: Option<RunOrigin>,
    pub coordinator: Option<RunCoordinator>,
    pub collaboration: Option<RunCollaboration>,
    pub git_ref: Option<String>,
    pub git_ref_object: Option<String>,
    pub allowed_git_ref: Option<GitRefAllowance>,
    pub sensitive_vars: Option<Vec<String>>,
    pub protected_values: Option<Vec<String>>,
    pub overrides: Option<RunOverrides>,
    pub workflow_version: Option<String>,
    pub expected_workflow_revision: Option<String>,
    pub checkpoint: Option<StartCheckpoint>,
}

#[derive(Clone, Debug, Default)]
pub struct CheckpointAttemptOptions {
    pub run_id: String,
    pub checkpoint: Option<String>,
    pub actor: Option<MutationActor>,
    pub admission_run_id: Option<String>,
    pub direct_admission_id: Option<String>,
}

/// What `validateStartRun` answers.
#[derive(Clone)]
pub struct ValidatedStart {
    pub definition: Rc<WorkflowDefinition>,
    pub vars: JsonObject,
    pub generation: Option<Rc<GenerationMaterial>>,
    pub git_ref_object: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForkPoint {
    Start,
    End,
}

/// A conversation to continue in a copy of its workspace.
#[derive(Clone, Debug)]
pub struct StepFork {
    pub workspace: Workspace,
    pub agent_id: String,
    pub host_id: String,
    pub open: Option<StepForkOpen>,
    pub record: StepForkRecord,
}

#[derive(Clone, Debug)]
pub struct StepForkOpen {
    pub session_id: String,
    pub at: Option<String>,
    pub source_cwd: String,
    pub source_additional_directories: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct StepForkRecord {
    pub from_step_run_id: String,
    pub from_session_id: String,
    pub at: Option<String>,
    pub point: ForkPoint,
    pub empty: bool,
}

/// Looks at the question once more, just before the answer is recorded.
pub type BeforeAnswer = Rc<dyn Fn(HumanInputRequest, RunState) -> LocalBoxFuture<'static, Result<()>>>;

#[derive(Clone, Default)]
pub struct AnswerGuard {
    pub command_id: Option<String>,
    pub before_answer: Option<BeforeAnswer>,
}

#[derive(Clone, Default)]
pub struct CancelGuard {
    pub command_id: Option<String>,
    pub before_cancel: Option<Rc<dyn Fn() -> LocalBoxFuture<'static, Result<()>>>>,
}

#[derive(Clone, Debug)]
pub struct HeldRunLease {
    pub lease: Lease,
    pub run_id: String,
    pub lapsed: bool,
}

/// A claim and the status of the run that holds it; `None` when that run is missing.
#[derive(Clone, Debug)]
pub struct HeldClaim {
    pub claim: WorkItemClaim,
    pub owner: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerRunHolder {
    Here,
    Elsewhere,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerRunStatus {
    Live,
    Ended,
    Cancelled,
    Missing,
}

/// The part of the orchestrator that hooks, peers, the plan and admission call. orrery-engine's
/// `Orchestrator` implements it, and has the rest of the methods itself.
#[async_trait(?Send)]
pub trait Orchestrator {
    fn stores(&self) -> &Rc<Stores>;
    fn clock(&self) -> &Rc<dyn Clock>;

    async fn validate_start_run(
        &self,
        options: &StartRunOptions,
        supplied: Option<Rc<GenerationMaterial>>,
    ) -> Result<ValidatedStart>;
    /// Create the run and return its id. `run` drives it.
    async fn start_run(&self, options: StartRunOptions, supplied: Option<Rc<GenerationMaterial>>) -> Result<String>;
    /// Drive the run to its end or its next pause. It goes on when the caller is dropped.
    async fn run(&self, run_id: &str) -> Result<RunState>;
    async fn resume(&self, run_id: &str) -> Result<RunState>;
    async fn cancel(
        &self,
        run_id: &str,
        reason: Option<String>,
        actor: Option<MutationActor>,
        guard: Option<CancelGuard>,
    ) -> Result<()>;
    async fn start_checkpoint_attempt(&self, options: CheckpointAttemptOptions) -> Result<String>;
    async fn retire_checkpoint_reservation(&self, source_run_id: &str, attempt_run_id: &str) -> Result<()>;

    async fn get_state(&self, run_id: &str) -> Result<RunState>;
    async fn get_summary(&self, run_id: &str) -> Result<RunSummary>;
    async fn definition_for(&self, workflow_id: &str, version: &str, stored: bool) -> Result<Rc<WorkflowDefinition>>;

    /// The run while it is admitted or driven here.
    fn hook_run(&self, run_id: &str) -> Option<HookAdmittingRun>;
    fn hook_generations(&self) -> Vec<Rc<GenerationMaterial>>;

    /// Fails when this process lost the run.
    fn peer_write_fence(&self, run_id: &str) -> Result<()>;
    async fn peer_run_holder(&self, run_id: &str) -> Result<PeerRunHolder>;
    async fn peer_run_status(&self, run_id: &str) -> Result<PeerRunStatus>;
    async fn peer_artifact_visible(&self, artifact_id: &str, run_id: Option<&str>, viewer_run_id: Option<&str>)
    -> bool;
}

/// `runLeaseResource`.
pub fn run_lease_resource(run_id: &str) -> String {
    format!("run:{run_id}")
}

/// `dryRunDefinitionKey`.
pub fn dry_run_definition_key(run_id: &str) -> String {
    format!("dry-run-definition:{run_id}")
}

/// `checkpointAttemptKey`.
pub fn checkpoint_attempt_key(source_run_id: &str, n: u32) -> String {
    format!("checkpoint-attempt:{source_run_id}:{n}")
}
