//! The engine over a workspace on disk, with everything that admits work to it: what `bootstrap` in
//! packages/cli/src/bootstrap.ts makes, from the crates below the daemon.

use std::rc::{Rc, Weak};

use async_trait::async_trait;
use orrery_admission::admission_retry::RegisteredRetryClaims;
use orrery_admission::configuration_generation::{
    ConfigurationGenerations, GenerationAssets, GenerationOptions, ValidateCustomNode,
};
use orrery_admission::direct_admission::DirectAdmissionService;
use orrery_admission::program::{ProgramOptions, ProgramService, ProgramSubmission, RequestSubmissionService};
use orrery_auth::credentials::{CredentialStore, IssueOptions, Issued};
use orrery_auth::principal::{Grant, Permission, ResourceScope, RunScope};
use orrery_base::{OrreryError, Result, Work, json, system_clock};
use orrery_control::admission_retry::SubmissionReceipts;
use orrery_control::request_submission::RetrySubmissions;
use orrery_core::config::parse_orrery_config;
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::parse_workflow;
use orrery_engine::orchestrator::{Orchestrator as Engine, OrchestratorOptions, RunLeaseOptions};
use orrery_model::admission_retry::{AdmissionRetryFaults, RetryOptions, RetryResult};
use orrery_model::submission::{SubmissionAuthority, SubmissionResult};
use orrery_model::{SubmissionCommand, WorkflowDefinition};
use orrery_plan::FileAdmissionStore;
use orrery_run::human_input::PausingHumanInput;
use orrery_run::model::{AgentRegistry, AgentSession, OpenSessionOptions, WorkflowRegistry};
use orrery_run::orchestrator::{Orchestrator, SessionFactory, SessionOrigin};
use orrery_run::step::NodeExecutorRegistry;
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::admission_retry_store::{FileRetryClaimStore, RetryClaimStoreOptions};
use orrery_store::{Stores, file_stores};
use tempfile::TempDir;

pub struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("this workspace has no agents"))
    }
}

/// The engine's submission service, as the daemon's models ask for it.
pub struct Submissions(pub Rc<RequestSubmissionService>);

#[async_trait(?Send)]
impl SubmissionReceipts for Submissions {
    async fn with_retry_authority(&self, authority: Rc<dyn SubmissionAuthority>, work: Work<'_>) -> Result<()> {
        self.0.with_retry_authority(authority, work()).await
    }
}

#[async_trait(?Send)]
impl RetrySubmissions for Submissions {
    async fn submit_retry(
        &self,
        command: SubmissionCommand,
        retry: RetryOptions,
        authority: Rc<dyn SubmissionAuthority>,
    ) -> Result<RetryResult<SubmissionResult>> {
        self.0.submit_retry(&command, retry, authority).await
    }
}

/// What a test changes of the workspace.
#[derive(Default)]
pub struct Setup {
    pub lease: RunLeaseOptions,
    /// The workflow that Requests are carried out by.
    pub program: Option<&'static str>,
    /// Put around the stores that everything uses.
    pub stores: Option<Box<dyn FnOnce(&mut Stores)>>,
    /// Where another daemon worked before. Default: a new one.
    pub directory: Option<Rc<TempDir>>,
    /// Default: the engine's own.
    pub executors: Option<Rc<NodeExecutorRegistry>>,
}

pub struct App {
    pub orchestrator: Rc<Engine>,
    pub generations: Rc<ConfigurationGenerations>,
    /// What was admitted under an idempotency key.
    pub retries: Rc<RegisteredRetryClaims>,
    pub retry_claims: FileRetryClaimStore,
    pub direct: Rc<DirectAdmissionService>,
    pub program: ProgramService,
    /// The directory of the stores.
    pub store_dir: String,
    _directory: Rc<TempDir>,
}

impl App {
    pub fn stores(&self) -> &Rc<Stores> {
        self.orchestrator.stores()
    }

    pub fn submissions(&self) -> Rc<Submissions> {
        let service = self.program.submissions().expect("the workspace admits Requests");
        Rc::new(Submissions(service.clone()))
    }
}

/// A workspace whose workflows are these files.
pub async fn app(workflows: &[&str], setup: Setup) -> App {
    let directory = setup.directory.unwrap_or_else(|| Rc::new(TempDir::new().unwrap()));
    let store_dir = directory.path().join(".orrery").to_str().unwrap().to_owned();
    let mut stores = file_stores(&store_dir, None, None).unwrap();
    if let Some(around) = setup.stores {
        around(&mut stores);
    }
    let definitions: Vec<WorkflowDefinition> = workflows
        .iter()
        .map(|text| parse_workflow(text, "workflow.yaml").unwrap())
        .collect();
    let mut registry = WorkflowRegistry::default();
    for definition in &definitions {
        registry.register(definition.clone());
    }
    let mut options = OrchestratorOptions::new(
        stores,
        Rc::new(AgentRegistry::new(system_clock())),
        Rc::new(registry),
        Rc::new(TemplateRegistry::default()),
        Rc::new(NoAgents),
    );
    options.lease = setup.lease;
    options.executors = setup.executors.clone();
    options.human_input = Some(Rc::new(PausingHumanInput));
    options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new(directory.path().to_str().unwrap())));
    let orchestrator = Engine::new(options);

    let generations = Rc::new(boot_generations(&orchestrator, definitions, setup.program, setup.executors).await);
    orchestrator.generations.set(Some(generations.clone()));
    let stores = orchestrator.stores().clone();
    let retry_claims = FileRetryClaimStore::new(RetryClaimStoreOptions {
        store_dir: store_dir.clone(),
        execution: stores.execution.clone(),
        faults: Rc::new(AdmissionRetryFaults),
        limits: None,
        lock_timeout_ms: None,
    })
    .unwrap();
    let claims = RegisteredRetryClaims::new(Rc::new(retry_claims.clone()), Rc::new(AdmissionRetryFaults));
    let retries = Rc::new(claims);
    let direct = DirectAdmissionService::new(stores, retries.clone(), generations.clone()).unwrap();
    let program = ProgramOptions {
        program_workflow_id: setup.program.unwrap_or("program").to_owned(),
        item_workflow_id: setup.program.map(str::to_owned),
        submission: Some(ProgramSubmission {
            admissions: Rc::new(FileAdmissionStore::new(store_dir.clone())),
            launches: generations.clone(),
            retries: Some(retries.clone()),
            authority: None,
        }),
    };
    App {
        program: ProgramService::new(orchestrator.clone(), program).unwrap(),
        orchestrator,
        generations,
        retries,
        retry_claims,
        direct: Rc::new(direct),
        store_dir,
        _directory: directory,
    }
}

async fn boot_generations(
    orchestrator: &Rc<Engine>,
    workflows: Vec<WorkflowDefinition>,
    program: Option<&str>,
    executors: Option<Rc<NodeExecutorRegistry>>,
) -> ConfigurationGenerations {
    let stores = orchestrator.stores();
    let admission: Weak<Engine> = Rc::downgrade(orchestrator);
    let admission: Weak<dyn Orchestrator> = admission;
    let assets = GenerationAssets {
        workflows,
        ..GenerationAssets::default()
    };
    let options = GenerationOptions {
        store: Rc::new(stores.execution.clone()),
        workflows: stores.workflows.clone(),
        load_assets: Rc::new(|_| Box::pin(async { Err(OrreryError::plain("this configuration is not edited")) })),
        admission: Rc::new(admission),
        validate_custom_node: executors
            .map(|executors| -> ValidateCustomNode { Rc::new(move |node| executors.validate_node(node)) }),
        node_types: None,
        restore_plugin_executors: None,
    };
    let mut config = json!({ "workflows": [], "templates": [] });
    if let Some(program) = program {
        config["program"] = json!({ "workflow": program, "itemWorkflow": program });
    }
    let config = parse_orrery_config(&config).unwrap();
    ConfigurationGenerations::boot(options, &config, "", Some(assets))
        .await
        .unwrap()
}

/// A credential with `permissions` over the principal's own runs of one workflow.
pub async fn issue_for(
    credentials: &CredentialStore,
    principal: &str,
    permissions: &[Permission],
    workflow_id: &str,
) -> Issued {
    let options = IssueOptions {
        principal: principal.to_owned(),
        permissions: Some(permissions.to_vec()),
        scope: Some(ResourceScope {
            workflows: Grant::Only(vec![workflow_id.to_owned()]),
            runs: RunScope::Owned,
            plans: None,
        }),
        ..IssueOptions::default()
    };
    credentials.issue(options).await.unwrap()
}
