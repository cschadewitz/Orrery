//! Admissions: configuration generations, the claims a retry finds again, and who admits.

use std::rc::{Rc, Weak};

use async_trait::async_trait;
use orrery_admission::admission_execution::{AdmissionExecutionPolicy, AdmissionExecutionRuntime};
use orrery_admission::admission_retry::RegisteredRetryClaims;
use orrery_admission::configuration_generation::*;
use orrery_admission::launch::*;
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_core::config::parse_orrery_config;
use orrery_model::admission_retry::AdmissionRetryFaults;
use orrery_model::submission::*;
use orrery_model::{MutationActor, SubmissionCommand};
use orrery_run::generation::WorkflowIdentity;
use orrery_run::orchestrator::{Orchestrator, OrchestratorControl, StartRunOptions};
use orrery_store::{ExecutionStore, FileRetryClaimStore, RetryClaimStoreOptions, Stores};
use orrery_testkit::TempWorkspace;

use super::people;
use super::runs::Runs;
use super::seam::Seam;

/// Give the orchestrator the generation of `config`, with the workflows it has.
pub async fn generate(runs: &Rc<Runs>, config: Json) -> Rc<ConfigurationGenerations> {
    let config = parse_orrery_config(&config).unwrap();
    let workflows = OrchestratorControl::workflows(&**runs);
    let assets = GenerationAssets {
        workflows: workflows.list().map(|workflow| (**workflow).clone()).collect(),
        ..GenerationAssets::default()
    };
    let orchestrator: Rc<dyn Orchestrator> = runs.clone();
    let stores = runs.stores();
    let executors = runs.engine.executors.clone();
    let options = GenerationOptions {
        store: Rc::new(stores.execution.clone()),
        workflows: stores.workflows.clone(),
        load_assets: Rc::new(move |_| {
            let assets = assets.clone();
            Box::pin(async move { Ok(assets) })
        }),
        admission: Rc::new(Rc::downgrade(&orchestrator) as Weak<dyn Orchestrator>),
        validate_custom_node: Some(Rc::new(move |node| executors.validate_node(node))),
        node_types: None,
        restore_plugin_executors: None,
    };
    let generations = ConfigurationGenerations::boot(options, &config, "test", None).await;
    let generations = Rc::new(generations.unwrap());
    runs.engine.generations.set(Some(generations.clone()));
    generations
}

/// Launches of a generation, with a look at each start.
pub struct Launcher {
    pub launches: Rc<dyn Launches>,
    /// Asked right before a run is created.
    pub before_start: Rc<Seam<(), ()>>,
}

impl Launcher {
    pub fn over(launches: Rc<dyn Launches>) -> Rc<Self> {
        let before_start = Rc::default();
        Rc::new(Launcher { launches, before_start })
    }

    fn watched(&self, launch: Rc<dyn CapturedLaunch>) -> Rc<dyn CapturedLaunch> {
        let before_start = self.before_start.clone();
        Rc::new(Watched { launch, before_start })
    }
}

struct Watched {
    launch: Rc<dyn CapturedLaunch>,
    before_start: Rc<Seam<(), ()>>,
}

#[async_trait(?Send)]
impl CapturedLaunch for Watched {
    fn generation_id(&self) -> &str {
        self.launch.generation_id()
    }
    fn workflow(&self) -> &WorkflowIdentity {
        self.launch.workflow()
    }
    async fn validate_start_run(&self, options: StartRunOptions) -> Result<LaunchCheck> {
        self.launch.validate_start_run(options).await
    }
    async fn start_run(&self, options: StartRunOptions) -> Result<String> {
        self.before_start.call((), async { Ok(()) }).await?;
        self.launch.start_run(options).await
    }
}

#[async_trait(?Send)]
impl Launches for Launcher {
    async fn capture_launch(&self, selection: LaunchSelection) -> Result<Rc<dyn CapturedLaunch>> {
        Ok(self.watched(self.launches.capture_launch(selection).await?))
    }
    async fn restore_launch(&self, recorded: RecordedLaunch, request_id: &str) -> Result<Rc<dyn CapturedLaunch>> {
        Ok(self.watched(self.launches.restore_launch(recorded, request_id).await?))
    }
    async fn restore_direct_launch(&self, recorded: RecordedLaunch) -> Result<Rc<dyn CapturedLaunch>> {
        Ok(self.watched(self.launches.restore_direct_launch(recorded).await?))
    }
}

/// The claims of a store directory.
pub fn claims(dir: &TempWorkspace, execution: Rc<dyn ExecutionStore>) -> Rc<RegisteredRetryClaims> {
    let store = Rc::new(claim_store(dir, execution));
    Rc::new(RegisteredRetryClaims::new(store, Rc::new(AdmissionRetryFaults)))
}

pub fn claim_store(dir: &TempWorkspace, execution: Rc<dyn ExecutionStore>) -> FileRetryClaimStore {
    let options = RetryClaimStoreOptions {
        store_dir: dir.path().to_string_lossy().into_owned(),
        execution,
        faults: Rc::new(AdmissionRetryFaults),
        limits: None,
        lock_timeout_ms: Some(30),
    };
    FileRetryClaimStore::new(options).unwrap()
}

/// The authority of the principal `owner`, for a Request and for a run alike. Its ownership of a run is
/// a record beside the generations.
pub struct Admitter {
    actor: MutationActor,
    stores: Rc<Stores>,
    /// Given the workflow the command names.
    pub authorize: Seam<Option<String>, ()>,
    pub on_run_admitted: Seam<String, ()>,
}

impl Admitter {
    pub fn new(stores: &Rc<Stores>) -> Rc<Self> {
        Rc::new(Admitter {
            actor: people::actor("owner", "credential-test"),
            stores: stores.clone(),
            authorize: Seam::default(),
            on_run_admitted: Seam::default(),
        })
    }

    async fn check(&self, workflow: Option<String>) -> Result<()> {
        self.authorize.call(workflow, async { Ok(()) }).await
    }

    async fn admitted(&self, run_id: &str) -> Result<()> {
        let (stores, key) = (self.stores.clone(), owner_key(run_id));
        let record = async move {
            match stores.execution.get_generation(&key).await? {
                None => stores.execution.put_generation(&key, owner()).await,
                Some(found) if found == owner() => Ok(()),
                Some(_) => Err(unowned()),
            }
        };
        self.on_run_admitted.call(run_id.to_owned(), record).await
    }
}

fn owner_key(run_id: &str) -> String {
    format!("fixture-owner:{run_id}")
}

fn owner() -> Json {
    json!({ "principalId": "owner" })
}

fn unowned() -> OrreryError {
    OrreryError::new(ErrorCode::RunState, "ownership unavailable")
}

#[async_trait(?Send)]
impl RunAdmissionVerifier for Admitter {
    async fn verify_run_admitted(&self, run_id: &str) -> Result<()> {
        match self.stores.execution.get_generation(&owner_key(run_id)).await? {
            Some(found) if found == owner() => Ok(()),
            _ => Err(unowned()),
        }
    }
}

#[async_trait(?Send)]
impl SubmissionAuthority for Admitter {
    fn workspace_id(&self) -> &str {
        "workspace-test"
    }
    fn actor(&self) -> &MutationActor {
        &self.actor
    }
    async fn authorize(&self, command: &SubmissionCommand) -> Result<()> {
        self.check(command.workflow_id.clone()).await
    }
    async fn on_run_admitted(&self, run_id: &str) -> Result<()> {
        self.admitted(run_id).await
    }
    fn verifier(&self) -> Option<&dyn RunAdmissionVerifier> {
        Some(self)
    }
}

#[async_trait(?Send)]
impl DirectAdmissionAuthority for Admitter {
    fn workspace_id(&self) -> &str {
        "workspace-test"
    }
    fn actor(&self) -> &MutationActor {
        &self.actor
    }
    async fn authorize(&self, command: &DirectAdmissionCommand) -> Result<()> {
        self.check(Some(command.workflow_id.clone())).await
    }
    async fn on_run_admitted(&self, run_id: &str) -> Result<()> {
        self.admitted(run_id).await
    }
    fn verifier(&self) -> Option<&dyn RunAdmissionVerifier> {
        Some(self)
    }
}

/// First attachment, with the authority as it is then.
#[async_trait(?Send)]
impl AdmissionExecutionRuntime for Admitter {
    async fn authorize(&self, policy: &AdmissionExecutionPolicy) -> Result<()> {
        let binding = &policy.binding;
        self.check(Some(binding.workflow.id.clone())).await?;
        self.verify_run_admitted(&binding.run_id).await
    }
}
