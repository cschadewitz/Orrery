//! The orchestrator as the crates below orrery-engine know it, with the types its callers pass.
//! From packages/engine/src/orchestrator.ts.

use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Clock, ErrorCode, Json, JsonObject, LocalBoxFuture, OrreryError, Promise, Result};

use crate::generation::{GenerationMaterial, Generations};
use crate::live_input::{ExecutionActivity, LiveExecution};
use crate::live_sessions::LiveSessions;
use crate::model::{
    AgentRegistry, AgentSession, EffectReviewDecision, EvalTrial, ExecutionInputs, FileRestore, GitRefAllowance,
    HumanInputRequest, Lease, MutationActor, OpenSessionOptions, OrreryConfigReview, RemoteDaemonSpec, RunCheckpoint,
    RunCollaboration, RunCoordinator, RunOneOff, RunOrigin, RunOverrides, RunState, RunSummary, RunTurnLimit, Stores,
    WorkItemClaim, WorkflowCapabilityScope, WorkflowDefinition, WorkflowGraph, WorkflowRegistry, Workspace,
};
use crate::run_context::RunContext;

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
    pub review: Option<OrreryConfigReview>,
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
    pub definition: Arc<WorkflowDefinition>,
    pub generation: Option<Rc<GenerationMaterial>>,
    pub parent_run_id: Option<String>,
    pub redact_secrets: Rc<dyn Fn(Json) -> Json>,
}

#[derive(Clone)]
pub struct InlineWorkflow {
    pub graph: Rc<WorkflowGraph>,
    pub id: String,
    pub version: Option<String>,
    pub capabilities: Option<WorkflowCapabilityScope>,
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
    /// The names in `vars` that a step set to `undefined`; they hold `null` there. Such a name hides the
    /// parent's var and the workflow's own, and the run has no var of that name.
    pub undefined_vars: Vec<String>,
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
    /// Trusted in-process only, never accepted by a wire schema: the eval trial a root run is (#2465,
    /// incubating flag `evals`); recorded on `run.created`. A child run takes its parent's.
    pub eval_trial: Option<EvalTrial>,
    /// Trusted in-process only, never accepted by a wire schema: the one-off graph a root run is (#2444,
    /// incubating flag `one-off-workflows`); recorded on `run.created`. It must be the graph being started,
    /// under the id of the coordinator action it was approved as.
    pub one_off: Option<RunOneOff>,
    pub git_ref: Option<String>,
    pub git_ref_object: Option<String>,
    pub allowed_git_ref: Option<GitRefAllowance>,
    /// Trusted in-process only: the commit an eval trial's own checkout starts from (#2471).
    pub base_commit: Option<String>,
    /// Trusted in-process only, and only to check a launch: a definition Orrery wrote itself and has not
    /// recorded yet (#2472). `start_run` refuses it.
    pub unrecorded: Option<Arc<WorkflowDefinition>>,
    pub sensitive_vars: Option<Vec<String>>,
    pub protected_values: Option<Vec<String>>,
    pub overrides: Option<RunOverrides>,
    /// How many agent turns this run and every child run below it may take before a person is asked
    /// whether it goes on (#2443, incubating flag `one-off-workflows`): a root run only. Children inherit
    /// it, and so does a checkpoint attempt, with its source's count. Recorded on `run.created`.
    pub turn_limit: Option<RunTurnLimit>,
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
    pub definition: Arc<WorkflowDefinition>,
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

/// What a caller of `cancel` adds (#474): a check of its current authority at the mutation boundary, and
/// the retry journal operation recorded on the run's `run.cancelled`, so a retried command can find its
/// own cancellation.
#[derive(Clone, Default)]
pub struct CancelGuard {
    /// Recorded on the named run only, never on the children a cancel reaches.
    pub command_id: Option<String>,
    /// Runs immediately before the cancellation takes effect: under the run's lease before
    /// `run.cancelled` is appended for a parked run, and before the abort of a run driven here.
    /// A parked run's children are cancelled before it, so the check runs before each of them too: a
    /// refusal stops the cancel there. Aborting a run driven here decides its whole tree at once, so
    /// what follows that abort is not checked again.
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
    async fn definition_for(&self, workflow_id: &str, version: &str, stored: bool) -> Result<Arc<WorkflowDefinition>>;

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

/// The `afterAnswer` of `answer`: runs once the answer is recorded, under the same lease.
pub type AfterAnswer = BeforeAnswer;

/// The answer to a parked question.
#[derive(Clone, Default)]
pub struct AnswerInput {
    pub request_id: String,
    pub answer: String,
    /// The run to look in. `None` looks in every run.
    pub run_id: Option<String>,
    /// Free text the person wrote beside the answer. It is recorded on `human.answered` and nothing
    /// reads it back.
    pub note: Option<String>,
    pub after_answer: Option<AfterAnswer>,
    pub actor: Option<MutationActor>,
    pub guard: AnswerGuard,
}

/// Who asks for an effect review or a file restore, and what they wrote.
#[derive(Clone, Debug, Default)]
pub struct ReviewOptions {
    pub actor: Option<MutationActor>,
    pub note: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct RestoreFilesOptions {
    pub actor: Option<MutationActor>,
    pub exclusive: bool,
}

#[derive(Clone, Debug)]
pub struct RestoredFiles {
    pub state: RunState,
    pub restore: FileRestore,
}

/// Whether a run's pending questions are wanted: `include` of `pendingInputs`.
pub type IncludeRun = Rc<dyn Fn(String) -> LocalBoxFuture<'static, Result<bool>>>;

/// What the daemon's control and read models call besides [`Orchestrator`].
#[async_trait(?Send)]
pub trait OrchestratorControl: Orchestrator {
    /// Stop driving every run where it stands, for good (#2597): the process is about to end.
    fn halt(&self);
    /// The identity this process holds run leases under.
    fn lease_holder(&self) -> &str;
    fn live_input(&self) -> Option<Rc<dyn LiveExecution>>;
    fn live_sessions(&self) -> &Rc<LiveSessions>;
    fn generations(&self) -> Option<Rc<dyn Generations>>;
    fn agents(&self) -> Rc<AgentRegistry>;
    /// The workflows a new run can start on: the current generation's, or the registry of a daemon
    /// without generations.
    fn workflows(&self) -> Rc<WorkflowRegistry>;
    /// One of those by id, or the graph of an inline id (`parent::node`).
    fn resolve_definition(&self, workflow_id: &str) -> Result<Arc<WorkflowDefinition>>;
    fn runtime_activity(&self) -> Option<Rc<dyn ExecutionActivity>>;

    async fn list_runs(&self) -> Result<Vec<String>>;
    /// One summary for each run in the store, oldest first. It never replays a run's step or agent
    /// events, so listing stays cheap as logs grow.
    async fn list_run_summaries(&self) -> Result<Vec<RunSummary>>;
    /// The questions waiting in `run_id` and its descendants, or in every run `include` takes.
    async fn pending_inputs(&self, run_id: Option<&str>, include: Option<IncludeRun>)
    -> Result<Vec<HumanInputRequest>>;

    /// Record a person's answer in the log of a parked run. The run is not continued: call `resume`
    /// afterwards.
    async fn answer(&self, input: AnswerInput) -> Result<HumanInputRequest>;
    /// Record an operator's review of a step attempt that may have acted and never reported an
    /// outcome (#357).
    async fn review_effect(
        &self,
        run_id: &str,
        step_run_id: &str,
        decision: EffectReviewDecision,
        options: ReviewOptions,
    ) -> Result<RunState>;
    /// Put the files Claude's edit tools changed in an interrupted step back (#1139).
    async fn restore_files(
        &self,
        run_id: &str,
        step_run_id: &str,
        options: RestoreFilesOptions,
    ) -> Result<RestoredFiles>;

    /// Who owns which work item. Optionally only the claims one run holds.
    async fn list_claims(&self, run_id: Option<&str>) -> Result<Vec<HeldClaim>>;
    /// Take a work item away from the run that claimed it.
    async fn release_claim(&self, work_item_id: &str, force: bool) -> Result<HeldClaim>;
    async fn list_leases(&self) -> Result<Vec<HeldRunLease>>;
    /// Take a run's leases, and its descendants' unless `descendants` is false, from their holder.
    async fn break_lease(&self, run_id: &str, force: bool, descendants: bool) -> Result<Vec<HeldRunLease>>;
}

/// Checks and marks a continuation under the run's lease, before the interpreter goes on.
pub type BeforeExecute = Rc<dyn Fn(Rc<RunContext>) -> LocalBoxFuture<'static, Result<()>>>;

/// A run that a continuation attached to.
#[derive(Clone, Debug)]
pub struct ContinuationAttachment {
    pub run_id: String,
    /// The run at its end or its next pause.
    pub completion: Promise<Result<RunState>>,
}

/// An orchestrator that can go on with a paused root under an admitted continuation.
#[async_trait(?Send)]
pub trait ContinuationRuns: OrchestratorControl {
    /// Take the paused root `run_id` and drive it on. Returns once `before_execute` has passed under
    /// the run's lease; the run goes on when the caller is dropped.
    async fn attach_continuation(&self, run_id: &str, before_execute: BeforeExecute) -> Result<ContinuationAttachment>;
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
