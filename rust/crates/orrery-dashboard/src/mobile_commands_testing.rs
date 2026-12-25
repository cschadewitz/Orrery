//! What the mobile command surface acts on, over files in a directory of its own: the engine, the
//! control model, the keyed operator commands with their retry journal, credentials and enrolled
//! devices.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::admission_retry::RegisteredRetryClaims;
use orrery_auth::credentials::CredentialStore;
use orrery_auth::engine::EngineSource;
use orrery_auth::guard::{Authorizer, AuthorizerOptions};
use orrery_auth::ownership::OwnershipStore;
use orrery_base::{Clock, FakeClock, Json, LocalBoxFuture, Result, Work, system_clock};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_control::operator_commands::{OperatorCommandModel, OperatorCommandRuns};
use orrery_core::workflow::parse_workflow;
use orrery_engine::orchestrator::{Orchestrator as Engine, OrchestratorOptions};
use orrery_js::json::to_value;
use orrery_model::admission_retry::AdmissionRetryFaults;
use orrery_model::{MutationActor, OrreryEvent, RunState, RunStatus};
use orrery_reads::ReadModel;
use orrery_run::human_input::PausingHumanInput;
use orrery_run::model::{AgentRegistry, TemplateRegistry, WorkflowRegistry};
use orrery_run::orchestrator::{
    Orchestrator as _, OrchestratorControl as _, SessionFactory, SessionOrigin, StartRunOptions,
};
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

struct Runs(Rc<Engine>);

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
    pub engine: Rc<Engine>,
    pub leases: Rc<Leases>,
    pub reads: Rc<ReadModel>,
    pub control: Rc<ControlModel>,
    pub commands: Rc<OperatorCommandModel>,
    pub authorizer: Rc<Authorizer>,
    pub credentials: Rc<CredentialStore>,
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
        let engine = Engine::new(OrchestratorOptions {
            human_input: Some(Rc::new(PausingHumanInput)),
            ..OrchestratorOptions::new(
                stores,
                Rc::new(AgentRegistry::new(system_clock())),
                Rc::new(workflows),
                Rc::new(TemplateRegistry::default()),
                Rc::new(NoAgents),
            )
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
                reads: reads.clone(),
                generations: None,
                permissions_file: None,
                config: None,
                clock: None,
            })),
            commands: Rc::new(OperatorCommandModel::new(claims, Rc::new(Runs(engine.clone()))).unwrap()),
            authorizer: Authorizer::new(AuthorizerOptions::new(EngineSource::new(engine.clone()), ownership)),
            credentials: Rc::new(CredentialStore::open(dir.join("credentials.json")).unwrap()),
            reads,
            leases,
            engine,
            dir,
        }
    }

    /// The owner's run, which the engine drove to its gate and let go.
    pub async fn parked(&self) -> ParkedRun {
        let owner = MutationActor {
            credential_id: Some("credential-desktop".to_owned()),
            ..MutationActor::new("owner".to_owned())
        };
        let options = StartRunOptions {
            workflow_id: Some("review".to_owned()),
            actor: Some(owner),
            ..StartRunOptions::default()
        };
        let run_id = self.engine.start_run(options, None).await.unwrap();
        // On the heap: a test's thread has a small stack.
        let state = Box::pin(self.engine.run(&run_id)).await.unwrap();
        assert_eq!(state.run.status, RunStatus::Paused);
        let mut waiting = self.engine.pending_inputs(Some(&run_id), None).await.unwrap();
        let request = waiting.pop().expect("the question of the gate");
        ParkedRun {
            run_id,
            step_run_id: request.step_run_id,
            request_id: request.id,
        }
    }

    /// The public events of a run that are of this kind.
    pub async fn events_of(&self, run_id: &str, kind: &str) -> Vec<Json> {
        let events = self.engine.stores().events.read(run_id).await.unwrap();
        of_kind(&events, kind)
    }

    /// The same events with what only the engine reads: a person with the credential they used.
    pub async fn protected_events_of(&self, run_id: &str, kind: &str) -> Vec<Json> {
        let stores = self.engine.stores();
        let events = stores.events.read(run_id).await.unwrap();
        of_kind(&execution_events(events, &*stores.execution).await.unwrap(), kind)
    }

    pub async fn status(&self, run_id: &str) -> RunStatus {
        self.engine.get_state(run_id).await.unwrap().run.status
    }
}

fn of_kind(events: &[OrreryEvent], kind: &str) -> Vec<Json> {
    let events = events.iter().map(to_value);
    events.filter(|event| event["type"] == kind).collect()
}

/// A clock at the real time, which the credential store reads, that a test can move on.
pub fn moving_clock() -> FakeClock {
    FakeClock::at(system_clock().now())
}
