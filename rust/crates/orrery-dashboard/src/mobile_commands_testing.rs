//! What the mobile command surface acts on, over files in a directory of its own: the engine's reads,
//! the control model, the keyed operator commands with their retry journal, credentials and enrolled
//! devices.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_admission::admission_retry::RegisteredRetryClaims;
use orrery_auth::credentials::CredentialStore;
use orrery_auth::engine::EngineSource;
use orrery_auth::guard::{Authorizer, AuthorizerOptions};
use orrery_auth::ownership::OwnershipStore;
use orrery_base::{Clock, ErrorCode, FakeClock, Json, LocalBoxFuture, OrreryError, Result, Work, json, system_clock};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_control::operator_commands::{OperatorCommandModel, OperatorCommandRuns};
use orrery_core::events::{pending_human_inputs, reduce_run};
use orrery_core::ids::{IdPrefix, new_id};
use orrery_core::workflow::parse_workflow;
use orrery_engine::orchestrator::{Orchestrator as Engine, OrchestratorOptions};
use orrery_js::json::{from_value, to_value};
use orrery_model::admission_retry::AdmissionRetryFaults;
use orrery_model::generated::model_run::EffectReviewDecision;
use orrery_model::{HumanInputRequest, MutationActor, OrreryEvent, RunState, RunStatus, RunSummary};
use orrery_reads::ReadModel;
use orrery_run::generation::{GenerationMaterial, Generations};
use orrery_run::live_input::{ExecutionActivity, LiveExecution};
use orrery_run::live_sessions::LiveSessions;
use orrery_run::model::{AgentRegistry, EventDraft, TemplateRegistry, WorkflowDefinition, WorkflowRegistry};
use orrery_run::orchestrator::*;
use orrery_store::*;
use orrery_testkit::TempWorkspace;

const REVIEW: &str = r#"id: review
name: Review
version: "1"
start: start
nodes:
  start: {type: start}
  gate: {type: gate, question: Continue?, options: [approve, reject]}
  end: {type: end}
edges: [{from: start, to: gate}, {from: gate, to: end, when: "choice == 'approve'"}, {from: gate, to: end, when: "choice == 'reject'"}]
"#;

/// Opens no session.
struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        unimplemented!()
    }
}

/// Runs once, while a lease is taken.
type WhileLeased = Box<dyn FnOnce() -> LocalBoxFuture<'static, ()>>;

/// The file lease store, with something that happens just before a cancel's lease is given.
pub struct Leases {
    file: Rc<dyn LeaseStore>,
    pub before_cancel: RefCell<Option<WhileLeased>>,
}

#[async_trait(?Send)]
impl LeaseStore for Leases {
    fn clock(&self) -> Option<Rc<dyn Clock>> {
        self.file.clock()
    }
    async fn with_ownership(&self, lease: &Lease, write: Work<'_>) -> Result<()> {
        self.file.with_ownership(lease, write).await
    }
    async fn acquire(&self, request: LeaseRequest) -> Result<Lease> {
        if request.note.as_deref() == Some("cancel") {
            let before = self.before_cancel.take();
            if let Some(before) = before {
                before().await;
            }
        }
        self.file.acquire(request).await
    }
    async fn renew(&self, lease: &Lease) -> Result<Option<Lease>> {
        self.file.renew(lease).await
    }
    async fn release(&self, lease: &Lease) -> Result<()> {
        self.file.release(lease).await
    }
    async fn get(&self, resource: &str) -> Result<Option<Lease>> {
        self.file.get(resource).await
    }
    async fn list(&self) -> Result<Vec<Lease>> {
        self.file.list().await
    }
    async fn force_release(&self, resource: &str) -> Result<Option<Lease>> {
        self.file.force_release(resource).await
    }
}

/// The engine, with the two writes the port of it does not have yet, `answer` and `cancel` of a parked
/// run. They take the run's lease, read the log again under it, ask the caller's guard and append, in
/// the order of engine/src/orchestrator.ts. Use the engine alone once it has them.
pub struct Parked {
    engine: Rc<Engine>,
    /// Who answered, in full: the public log keeps the person and not the credential.
    pub answered_by: RefCell<Vec<Option<MutationActor>>>,
}

impl Parked {
    async fn leased<T>(&self, run_id: &str, note: Option<&str>, write: impl AsyncFnOnce() -> Result<T>) -> Result<T> {
        let holder = new_id(IdPrefix::Orchestrator);
        let leases = &self.stores().leases;
        let request = LeaseRequest {
            resource: run_lease_resource(run_id),
            holder: holder.clone(),
            ttl_ms: None,
            note: note.map(str::to_owned),
        };
        let lease = leases.acquire(request).await?;
        if !owns_lease(&lease, &holder) {
            return Err(OrreryError::new(
                ErrorCode::RunLeased,
                format!("run {run_id} is leased"),
            ));
        }
        let written = with_ownership(&**leases, &lease, write).await;
        leases.release(&lease).await?;
        written
    }

    async fn now(&self, run_id: &str) -> Result<RunState> {
        reduce_run(&self.stores().events.read(run_id).await?)
    }

    /// Write an event of a run as the process that drives it does.
    pub async fn record(&self, run_id: &str, kind: &str, payload: Json) -> Result<OrreryEvent> {
        let event = json!({ "type": kind, "runId": run_id, "payload": payload });
        let event = from_value(event).map_err(OrreryError::foreign)?;
        self.stores().events.append(event).await
    }

    pub async fn events_of(&self, run_id: &str, kind: &str) -> Vec<Json> {
        let events = self.stores().events.read(run_id).await.unwrap();
        let events = events.iter().map(to_value);
        events.filter(|event| event["type"] == kind).collect()
    }
}

#[async_trait(?Send)]
impl Orchestrator for Parked {
    fn stores(&self) -> &Rc<Stores> {
        self.engine.stores()
    }
    fn clock(&self) -> &Rc<dyn Clock> {
        self.engine.clock()
    }
    async fn get_state(&self, run_id: &str) -> Result<RunState> {
        self.engine.get_state(run_id).await
    }
    async fn get_summary(&self, run_id: &str) -> Result<RunSummary> {
        self.engine.get_summary(run_id).await
    }
    async fn definition_for(&self, workflow_id: &str, version: &str, stored: bool) -> Result<Arc<WorkflowDefinition>> {
        self.engine.definition_for(workflow_id, version, stored).await
    }
    async fn cancel(
        &self,
        run_id: &str,
        reason: Option<String>,
        actor: Option<MutationActor>,
        guard: Option<CancelGuard>,
    ) -> Result<()> {
        let ended = |state: &RunState| {
            let status = state.run.status;
            matches!(status, RunStatus::Completed | RunStatus::Failed | RunStatus::Cancelled)
        };
        if ended(&self.get_state(run_id).await?) {
            return Ok(());
        }
        let guard = guard.unwrap_or_default();
        self.leased(run_id, Some("cancel"), async || {
            if ended(&self.now(run_id).await?) {
                return Ok(());
            }
            if let Some(before_cancel) = &guard.before_cancel {
                before_cancel().await?;
            }
            let cancelled = orrery_model::RunCancelled {
                reason,
                actor,
                command_id: guard.command_id,
            };
            let event = EventDraft::from(cancelled).for_run(run_id);
            self.stores().events.append(event).await.map(drop)
        })
        .await
    }

    async fn validate_start_run(
        &self,
        _: &StartRunOptions,
        _: Option<Rc<GenerationMaterial>>,
    ) -> Result<ValidatedStart> {
        unimplemented!()
    }
    async fn start_run(&self, _: StartRunOptions, _: Option<Rc<GenerationMaterial>>) -> Result<String> {
        unimplemented!()
    }
    async fn run(&self, _: &str) -> Result<RunState> {
        unimplemented!()
    }
    async fn resume(&self, _: &str) -> Result<RunState> {
        unimplemented!()
    }
    async fn start_checkpoint_attempt(&self, _: CheckpointAttemptOptions) -> Result<String> {
        unimplemented!()
    }
    async fn retire_checkpoint_reservation(&self, _: &str, _: &str) -> Result<()> {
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

#[async_trait(?Send)]
impl OrchestratorControl for Parked {
    fn lease_holder(&self) -> &str {
        self.engine.lease_holder()
    }
    fn live_input(&self) -> Option<Rc<dyn LiveExecution>> {
        OrchestratorControl::live_input(&*self.engine)
    }
    fn live_sessions(&self) -> &Rc<LiveSessions> {
        self.engine.live_sessions()
    }
    fn generations(&self) -> Option<Rc<dyn Generations>> {
        OrchestratorControl::generations(&*self.engine)
    }
    fn agents(&self) -> Rc<AgentRegistry> {
        self.engine.agents()
    }
    fn workflows(&self) -> Rc<WorkflowRegistry> {
        self.engine.workflows()
    }
    fn resolve_definition(&self, workflow_id: &str) -> Result<Arc<WorkflowDefinition>> {
        self.engine.resolve_definition(workflow_id)
    }
    fn runtime_activity(&self) -> Option<Rc<dyn ExecutionActivity>> {
        OrchestratorControl::runtime_activity(&*self.engine)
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
    async fn list_claims(&self, run_id: Option<&str>) -> Result<Vec<HeldClaim>> {
        self.engine.list_claims(run_id).await
    }
    async fn list_leases(&self) -> Result<Vec<HeldRunLease>> {
        self.engine.list_leases().await
    }
    async fn break_lease(&self, run_id: &str, force: bool, descendants: bool) -> Result<Vec<HeldRunLease>> {
        self.engine.break_lease(run_id, force, descendants).await
    }

    async fn answer(&self, input: AnswerInput) -> Result<HumanInputRequest> {
        let run_id = input.run_id.clone().expect("the run of the question");
        self.leased(&run_id, None, async || {
            let state = self.now(&run_id).await?;
            let mut waiting = pending_human_inputs(&state).into_iter();
            let request = waiting.find(|request| request.id == input.request_id).cloned();
            let Some(request) = request else {
                let message = format!("no pending human input '{}'", input.request_id);
                return Err(OrreryError::new(ErrorCode::RunState, message));
            };
            if let Some(before_answer) = &input.guard.before_answer {
                before_answer(request.clone(), state).await?;
            }
            let mut answered =
                orrery_model::HumanAnswered::new(request.step_run_id.clone(), request.id.clone(), input.answer.clone());
            answered.actor = input.actor.clone();
            self.answered_by.borrow_mut().push(input.actor.clone());
            answered.command_id = input.guard.command_id.clone();
            let event = EventDraft::from(answered).for_run(run_id.clone());
            self.stores().events.append(event).await?;
            let mut state = self.now(&run_id).await?;
            Ok(state
                .human_inputs
                .shift_remove(&request.id)
                .expect("the answered question"))
        })
        .await
    }

    async fn review_effect(&self, _: &str, _: &str, _: EffectReviewDecision, _: ReviewOptions) -> Result<RunState> {
        unimplemented!()
    }
    async fn restore_files(&self, _: &str, _: &str, _: RestoreFilesOptions) -> Result<RestoredFiles> {
        unimplemented!()
    }
    async fn release_claim(&self, _: &str, _: bool) -> Result<HeldClaim> {
        unimplemented!()
    }
}

struct Runs(Rc<Parked>);

#[async_trait(?Send)]
impl OperatorCommandRuns for Runs {
    async fn get_state(&self, run_id: &str) -> Result<RunState> {
        self.0.get_state(run_id).await
    }
    async fn events(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.0.stores().events.read(run_id).await
    }
}

/// A run parked on its gate, and the question it waits on.
#[derive(Clone)]
pub struct ParkedRun {
    pub run_id: String,
    pub step_run_id: String,
    pub request_id: String,
}

/// The daemon's models over one store on disk.
pub struct Workspace {
    pub dir: TempWorkspace,
    pub engine: Rc<Parked>,
    pub leases: Rc<Leases>,
    pub reads: Rc<ReadModel>,
    pub control: Rc<ControlModel>,
    pub commands: Rc<OperatorCommandModel>,
    pub authorizer: Rc<Authorizer>,
    pub credentials: Rc<CredentialStore>,
    runs: Cell<usize>,
}

impl Workspace {
    pub fn new() -> Self {
        let dir = TempWorkspace::new();
        let store_dir = dir.path().to_string_lossy().into_owned();
        let mut stores = file_stores(&store_dir, None, None).unwrap();
        let leases = Rc::new(Leases {
            file: stores.leases.clone(),
            before_cancel: RefCell::default(),
        });
        stores.leases = leases.clone();
        let execution = stores.execution.clone();
        let mut workflows = WorkflowRegistry::default();
        workflows.register(parse_workflow(REVIEW, "review.yaml").unwrap());
        let engine = Rc::new(Parked {
            engine: Engine::new(OrchestratorOptions::new(
                stores,
                Rc::new(AgentRegistry::new(system_clock())),
                Rc::new(workflows),
                Rc::new(TemplateRegistry::default()),
                Rc::new(NoAgents),
            )),
            answered_by: RefCell::default(),
        });
        let faults = Rc::new(AdmissionRetryFaults);
        let journal = FileRetryClaimStore::new(RetryClaimStoreOptions {
            store_dir,
            execution,
            faults: faults.clone(),
            limits: None,
            lock_timeout_ms: None,
        });
        let claims = Rc::new(RegisteredRetryClaims::new(Rc::new(journal.unwrap()), faults));
        let reads = Rc::new(ReadModel::new(engine.clone(), None));
        let ownership = OwnershipStore::open(dir.join("ownership.json")).unwrap();
        Workspace {
            control: Rc::new(ControlModel::new(ControlModelOptions {
                orchestrator: engine.clone(),
                engine: None,
                reads: reads.clone(),
                generations: None,
                permissions_file: None,
                config: None,
                clock: None,
            })),
            commands: Rc::new(OperatorCommandModel::new(claims, Rc::new(Runs(engine.clone()))).unwrap()),
            authorizer: Authorizer::new(AuthorizerOptions::new(EngineSource::new(engine.clone()), ownership)),
            credentials: Rc::new(CredentialStore::open(dir.join("credentials.json")).unwrap()),
            runs: Cell::default(),
            reads,
            leases,
            engine,
            dir,
        }
    }

    /// A run parked on its gate, as the engine leaves its log.
    pub async fn parked(&self) -> ParkedRun {
        let n = self.runs.replace(self.runs.get() + 1);
        let run = ParkedRun {
            run_id: format!("run_{n}"),
            step_run_id: format!("step_{n}"),
            request_id: format!("hin_{n}"),
        };
        let ParkedRun {
            run_id,
            step_run_id,
            request_id,
        } = &run;
        let workspace = json!({ "hostId": "local", "cwd": self.dir.path(), "provider": "local" });
        let created = json!({
            "workflowId": "review", "workflowVersion": "1", "vars": {}, "workspace": workspace, "depth": 0,
        });
        let gate = json!({ "stepRunId": step_run_id, "nodeId": "gate", "nodeType": "gate", "attempt": 1 });
        let options = json!([{ "id": "approve", "label": "approve" }, { "id": "reject", "label": "reject" }]);
        let requested = json!({
            "stepRunId": step_run_id, "requestId": request_id, "kind": "decision", "question": "Continue?",
            "options": options, "context": {},
        });
        for (kind, payload) in [
            ("run.created", created),
            ("run.started", json!({})),
            ("step.scheduled", gate),
            (
                "step.started",
                json!({ "stepRunId": step_run_id, "inputArtifactIds": [] }),
            ),
            ("human.requested", requested),
            (
                "step.waiting",
                json!({ "stepRunId": step_run_id, "on": "human-input", "detail": request_id }),
            ),
            ("run.paused", json!({ "reason": "waiting for a person" })),
        ] {
            self.engine.record(run_id, kind, payload).await.unwrap();
        }
        assert_eq!(self.status(run_id).await, RunStatus::Paused);
        run
    }

    pub async fn status(&self, run_id: &str) -> RunStatus {
        self.engine.get_state(run_id).await.unwrap().run.status
    }
}

/// A clock at the real time, which the credential store reads, that a test can move on.
pub fn moving_clock() -> FakeClock {
    FakeClock::at(system_clock().now())
}
