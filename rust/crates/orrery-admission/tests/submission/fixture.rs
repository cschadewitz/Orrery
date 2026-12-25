//! A submission service with everything it asks. From
//! packages/engine/test/request-submission-fixture.ts.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use orrery_admission::admission_execution::{AdmissionExecutionPolicy, AdmissionExecutionRuntime};
use orrery_admission::admission_retry::RegisteredRetryClaims;
use orrery_admission::configuration_generation::{ConfigurationGenerations, GenerationAssets, GenerationOptions};
use orrery_admission::launch::{CapturedLaunch, LaunchCheck, LaunchSelection, Launches, RecordedLaunch};
use orrery_admission::program::{
    ProgramOptions, ProgramService, ProgramSubmission, RequestSubmissionOptions, RequestSubmissionService,
};
use orrery_base::{Clock, ErrorCode, FakeClock, Json, JsonObject, OrreryError, Result, json};
use orrery_core::config::parse_orrery_config;
use orrery_core::workflow::{parse_workflow, workflow_revision};
use orrery_js::json::from_value;
use orrery_model::submission::{RunAdmissionVerifier, SubmissionAuthority, SubmissionResult, SubmissionService as _};
use orrery_model::{MutationActor, Request, SubmissionCommand, WorkflowDefinition};
use orrery_plan::{AdmissionStore, FileAdmissionStore, MemoryAdmissionStore};
use orrery_run::generation::{GenerationMaterial, WorkflowIdentity};
use orrery_run::orchestrator::{Orchestrator, StartRunOptions};
use orrery_store::{Stores, file_stores, memory_stores};

use crate::engine::Engine;
use crate::faults::{Admissions, Documents, Events, Execution};

#[derive(Clone, Copy, Default)]
pub struct Options {
    /// The program refuses inputs that it does not declare.
    pub strict_inputs: bool,
    /// The program's `token` is no secret.
    pub public_token: bool,
    /// Another workflow beside the program.
    pub also: Option<&'static str>,
}

type Check = Rc<dyn Fn(&SubmissionCommand) -> Result<()>>;

/// Who submits: a principal that owns the runs whose ownership was stored.
pub struct Authority {
    workspace_id: String,
    actor: MutationActor,
    stores: Rc<Stores>,
    pub check: RefCell<Check>,
    /// The next attribution of a run fails.
    pub fail_next_owner: Cell<bool>,
    pub admitted: Cell<usize>,
}

impl Authority {
    pub fn new(stores: Rc<Stores>, workspace_id: &str, principal_id: &str) -> Rc<Self> {
        Rc::new(Self::own(stores, workspace_id, principal_id))
    }

    fn own(stores: Rc<Stores>, workspace_id: &str, principal_id: &str) -> Self {
        Authority {
            workspace_id: workspace_id.to_owned(),
            actor: MutationActor {
                credential_id: Some("credential-test".to_owned()),
                ..MutationActor::new(principal_id.to_owned())
            },
            stores,
            check: RefCell::new(Rc::new(|_| Ok(()))),
            fail_next_owner: Cell::new(false),
            admitted: Cell::new(0),
        }
    }

    pub fn refuse(&self, message: &'static str) {
        self.check.replace(Rc::new(move |_| Err(OrreryError::plain(message))));
    }

    /// The same principal, signed in with another credential.
    pub fn with_credential(&self, credential_id: &str) -> Rc<Self> {
        let mut other = Self::own(self.stores.clone(), &self.workspace_id, &self.actor.principal_id);
        other.actor.credential_id = Some(credential_id.to_owned());
        Rc::new(other)
    }

    fn unowned() -> OrreryError {
        OrreryError::new(ErrorCode::RunState, "ownership unavailable")
    }

    pub async fn owner(&self, run_id: &str) -> Option<Json> {
        let key = format!("fixture-owner:{run_id}");
        self.stores.execution.get_generation(&key).await.unwrap()
    }
}

#[async_trait(?Send)]
impl SubmissionAuthority for Authority {
    fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    fn actor(&self) -> &MutationActor {
        &self.actor
    }

    async fn authorize(&self, command: &SubmissionCommand) -> Result<()> {
        let check = self.check.borrow().clone();
        check(command)
    }

    async fn on_run_admitted(&self, run_id: &str) -> Result<()> {
        if self.fail_next_owner.take() {
            return Err(OrreryError::plain("owner write failed"));
        }
        self.admitted.set(self.admitted.get() + 1);
        let key = format!("fixture-owner:{run_id}");
        match self.owner(run_id).await {
            None => {
                self.stores
                    .execution
                    .put_generation(&key, json!({ "principalId": "owner" }))
                    .await
            }
            Some(owner) if owner["principalId"] == "owner" => Ok(()),
            Some(_) => Err(Self::unowned()),
        }
    }

    fn verifier(&self) -> Option<&dyn RunAdmissionVerifier> {
        Some(self)
    }
}

#[async_trait(?Send)]
impl RunAdmissionVerifier for Authority {
    async fn verify_run_admitted(&self, run_id: &str) -> Result<()> {
        let owner = self.owner(run_id).await.unwrap_or_default();
        if owner["principalId"] == "owner" {
            Ok(())
        } else {
            Err(Self::unowned())
        }
    }
}

/// Whoever may submit the program, and owns the run, may have it driven.
struct Attaching(Rc<Authority>);

#[async_trait(?Send)]
impl AdmissionExecutionRuntime for Attaching {
    async fn authorize(&self, policy: &AdmissionExecutionPolicy) -> Result<()> {
        let command = SubmissionCommand {
            workflow_id: Some(policy.binding.workflow.id.clone()),
            ..SubmissionCommand::new(String::new(), String::new())
        };
        self.0.authorize(&command).await?;
        self.0.verify_run_admitted(&policy.binding.run_id).await
    }
}

/// The launches of the program, with a configuration that a test can change.
pub struct FixtureLaunches {
    engine: Rc<Engine>,
    pub generations: Rc<ConfigurationGenerations>,
    pub generation: RefCell<String>,
    pub captured: Cell<usize>,
    pub before_start: RefCell<Option<Rc<dyn Fn()>>>,
    /// The provider says that it does not record admissions.
    pub uncorrelated: Cell<bool>,
    /// The provider says that it records admissions, and does not.
    pub forgets: Cell<bool>,
}

struct FixtureLaunch {
    launches: Weak<FixtureLaunches>,
    engine: Rc<Engine>,
    material: Rc<GenerationMaterial>,
    workflow: WorkflowIdentity,
    captured: String,
    uncorrelated: bool,
}

impl FixtureLaunch {
    fn pinned(&self, options: StartRunOptions) -> StartRunOptions {
        StartRunOptions {
            workflow_id: Some(self.workflow.id.clone()),
            workflow_version: Some(self.workflow.version.clone()),
            expected_workflow_revision: Some(self.workflow.revision.clone()),
            ..options
        }
    }
}

#[async_trait(?Send)]
impl CapturedLaunch for FixtureLaunch {
    fn generation_id(&self) -> &str {
        &self.material.snapshot.id
    }

    fn workflow(&self) -> &WorkflowIdentity {
        &self.workflow
    }

    fn correlates_admissions(&self) -> bool {
        !self.uncorrelated
    }

    fn takes_reserved_run_ids(&self) -> bool {
        false
    }

    async fn validate_start_run(&self, options: StartRunOptions) -> Result<LaunchCheck> {
        let options = self.pinned(options);
        let checked = self
            .engine
            .validate_start_run(&options, Some(self.material.clone()))
            .await?;
        Ok(LaunchCheck {
            git_ref_object: checked.git_ref_object,
        })
    }

    async fn start_run(&self, options: StartRunOptions) -> Result<String> {
        let launches = self.launches.upgrade().expect("the fixture");
        let before = launches.before_start.borrow().clone();
        if let Some(before) = before {
            before();
        }
        let mut options = self.pinned(options);
        // Fixture defaults captured by value, even if the generation changes during persistence.
        let mut vars = JsonObject::from_iter([("capturedGeneration".to_owned(), self.captured.clone().into())]);
        vars.extend(options.vars.take().unwrap_or_default());
        options.vars = Some(vars);
        if launches.forgets.get() {
            options.request_admission_id = None;
        }
        self.engine.start_run(options, Some(self.material.clone())).await
    }
}

/// A `Launches` that is held by its launches too.
pub struct Launching(pub Rc<FixtureLaunches>);

#[async_trait(?Send)]
impl Launches for Launching {
    async fn capture_launch(&self, selection: LaunchSelection) -> Result<Rc<dyn CapturedLaunch>> {
        let own = &self.0;
        own.captured.set(own.captured.get() + 1);
        let captured = own.generation.borrow().clone();
        if selection.expected_config_generation.is_some() && captured != "fixture-generation-1" {
            return Err(OrreryError::new(ErrorCode::ConfigStale, "generation changed"));
        }
        let material = match &selection.expected_config_generation {
            Some(expected) => own.generations.restore(expected).await?,
            None => own.generations.current(),
        };
        let options = StartRunOptions {
            workflow_id: Some(selection.workflow_id.unwrap_or_else(|| "program".to_owned())),
            workflow_version: selection.workflow_version,
            expected_workflow_revision: selection.expected_workflow_revision,
            ..StartRunOptions::default()
        };
        let checked = own.engine.validate_start_run(&options, Some(material.clone())).await?;
        let definition = checked.definition;
        Ok(Rc::new(FixtureLaunch {
            launches: Rc::downgrade(own),
            engine: own.engine.clone(),
            workflow: WorkflowIdentity {
                id: definition.id.clone(),
                version: definition.version.clone(),
                revision: workflow_revision(&definition),
            },
            material,
            captured,
            uncorrelated: own.uncorrelated.get(),
        }))
    }

    async fn restore_launch(&self, recorded: RecordedLaunch, _: &str) -> Result<Rc<dyn CapturedLaunch>> {
        let selection = LaunchSelection {
            workflow_id: Some(recorded.workflow.id),
            workflow_version: Some(recorded.workflow.version),
            expected_workflow_revision: Some(recorded.workflow.revision),
            expected_config_generation: Some(recorded.generation_id),
            ..LaunchSelection::request()
        };
        self.capture_launch(selection).await
    }

    async fn restore_direct_launch(&self, _: RecordedLaunch) -> Result<Rc<dyn CapturedLaunch>> {
        unimplemented!()
    }
}

pub fn workflow(text: &str) -> WorkflowDefinition {
    parse_workflow(text, "<inline>").unwrap()
}

fn program(options: Options) -> WorkflowDefinition {
    workflow(&format!(
        "
id: program
name: Program
version: '1'
inputSchema:
  unknown: {}
  fields:
    request: {{ type: object }}
    capturedGeneration: {{ type: string }}
    token: {{ type: string, sensitive: {} }}
start: s
nodes:
  s: {{ type: start }}
  e: {{ type: end }}
edges: [{{ from: s, to: e }}]
",
        if options.strict_inputs { "reject" } else { "allow" },
        !options.public_token,
    ))
}

pub struct Fixture {
    pub engine: Rc<Engine>,
    pub clock: FakeClock,
    pub stores: Rc<Stores>,
    pub requests: Rc<Documents<Request>>,
    pub events: Rc<Events>,
    pub execution: Rc<Execution>,
    pub admissions: Rc<Admissions>,
    pub launches: Rc<FixtureLaunches>,
    pub authority: Rc<Authority>,
    pub service: Rc<RequestSubmissionService>,
}

impl Fixture {
    pub async fn new() -> Self {
        Self::with(Options::default()).await
    }

    pub async fn with(options: Options) -> Self {
        let admissions = Rc::new(MemoryAdmissionStore::default());
        Self::over(|clock| memory_stores(Some(clock)), admissions, options).await
    }

    /// Over the files in `dir`, as another process would open them.
    pub async fn open(dir: &str, options: Options) -> Self {
        let stores = |clock| file_stores(dir, Some(clock), None).unwrap();
        Self::over(stores, Rc::new(FileAdmissionStore::new(dir)), options).await
    }

    pub async fn over(
        stores: impl FnOnce(Rc<dyn Clock>) -> Stores,
        admissions: Rc<dyn AdmissionStore>,
        options: Options,
    ) -> Self {
        let clock = FakeClock::new();
        let shared: Rc<dyn Clock> = Rc::new(clock.clone());
        let mut stores = stores(shared.clone());
        let requests = Documents::over(stores.requests);
        let events = Events::over(stores.events);
        let execution = Execution::over(stores.execution);
        stores.requests = requests.clone();
        stores.events = events.clone();
        stores.execution = execution.clone();
        let workflows = Vec::from_iter([program(options)].into_iter().chain(options.also.map(workflow)));
        let engine = Engine::new(stores, shared, workflows.clone());
        let stores = engine.stores().clone();
        let surface: Rc<dyn Orchestrator> = engine.own.clone();
        let options = GenerationOptions {
            store: Rc::new(stores.execution.clone()),
            workflows: stores.workflows.clone(),
            load_assets: Rc::new(move |_| {
                let workflows = workflows.clone();
                Box::pin(async move {
                    Ok(GenerationAssets {
                        workflows,
                        ..GenerationAssets::default()
                    })
                })
            }),
            admission: Rc::new(Rc::downgrade(&surface)),
            validate_custom_node: None,
            node_types: None,
            restore_plugin_executors: None,
        };
        let config = json!({ "agents": [], "program": { "workflow": "program", "itemWorkflow": "program" } });
        let config = parse_orrery_config(&config).unwrap();
        let generations = ConfigurationGenerations::boot(options, &config, "fixture", None)
            .await
            .unwrap();
        let generations = Rc::new(generations);
        engine.own.generations.set(Some(generations.clone()));
        let launches = Rc::new(FixtureLaunches {
            engine: engine.clone(),
            generations,
            generation: RefCell::new("fixture-generation-1".to_owned()),
            captured: Cell::new(0),
            before_start: RefCell::new(None),
            uncorrelated: Cell::new(false),
            forgets: Cell::new(false),
        });
        let admissions = Admissions::over(admissions);
        let authority = Authority::new(stores.clone(), "workspace-test", "owner");
        let attaching = Attaching(authority.clone());
        engine.own.admission_execution.set(Some(Rc::new(attaching)));
        let mut fixture = Fixture {
            service: Rc::new(submissions(&engine, &admissions, launching(&launches), None)),
            engine,
            clock,
            stores,
            requests,
            events,
            execution,
            admissions,
            launches,
            authority,
        };
        fixture.service = Rc::new(fixture.another_service());
        fixture
    }

    /// Another service over the same stores, as after a restart.
    pub fn another_service(&self) -> RequestSubmissionService {
        submissions(&self.engine, &self.admissions, launching(&self.launches), None)
    }

    /// A service over the same stores that submits under retry claims.
    pub fn retrying(&self, launches: Rc<dyn Launches>, retries: Rc<RegisteredRetryClaims>) -> RequestSubmissionService {
        submissions(&self.engine, &self.admissions, launches, Some(retries))
    }

    pub fn program(&self) -> ProgramService {
        let submission = ProgramSubmission {
            admissions: self.admissions.clone(),
            launches: launching(&self.launches),
            retries: None,
            authority: Some(self.authority.clone()),
        };
        let options = ProgramOptions {
            submission: Some(submission),
            ..ProgramOptions::default()
        };
        ProgramService::new(self.engine.clone(), options).unwrap()
    }

    pub async fn submit(&self, command: SubmissionCommand) -> Result<SubmissionResult> {
        self.service.submit(command, self.authority.clone(), None).await
    }

    pub async fn reconcile(&self, admission_id: &str) -> Result<SubmissionResult> {
        self.service.reconcile(admission_id, self.authority.clone()).await
    }

    /// Nothing of a submission was written.
    pub async fn assert_untouched(&self) {
        assert_eq!(self.admissions.records().list().await.unwrap(), []);
        assert_eq!(self.stores.requests.list().await.unwrap(), []);
        assert_eq!(self.engine.list_runs().await, Vec::<String>::new());
    }

    /// Start a run beside the service.
    pub async fn start(&self, workflow_id: &str, request_id: Option<&str>, vars: Json) -> String {
        let options = StartRunOptions {
            workflow_id: Some(workflow_id.to_owned()),
            request_id: request_id.map(str::to_owned),
            actor: request_id.map(|_| self.authority.actor().clone()),
            vars: vars.as_object().cloned(),
            ..StartRunOptions::default()
        };
        self.engine.start_run(options, None).await.unwrap()
    }
}

pub fn launching(launches: &Rc<FixtureLaunches>) -> Rc<dyn Launches> {
    Rc::new(Launching(launches.clone()))
}

fn submissions(
    engine: &Rc<Engine>,
    admissions: &Rc<Admissions>,
    launches: Rc<dyn Launches>,
    retries: Option<Rc<RegisteredRetryClaims>>,
) -> RequestSubmissionService {
    let options = RequestSubmissionOptions {
        stores: engine.stores().clone(),
        clock: engine.clock().clone(),
        admissions: admissions.clone(),
        launches,
        retries,
    };
    RequestSubmissionService::new(options).unwrap()
}

/// "Build it", with other fields.
pub fn command(changes: Json) -> SubmissionCommand {
    let mut command = json!({ "title": "Build it", "body": "A useful feature" });
    command
        .as_object_mut()
        .unwrap()
        .extend(changes.as_object().unwrap().clone());
    from_value(command).unwrap()
}

/// The admission's id, its Request's and its run's.
pub fn accepted(result: &SubmissionResult) -> (String, String, String) {
    let SubmissionResult::Accepted {
        admission_id,
        request_id,
        run_id,
    } = result
    else {
        panic!("not accepted: {result:?}");
    };
    (admission_id.clone(), request_id.clone(), run_id.clone())
}

pub fn assert_incomplete(result: &SubmissionResult) {
    assert!(
        matches!(result, SubmissionResult::RecoverableFailure { .. }),
        "{result:?}"
    );
}

/// A temporary folder and its path as text.
pub struct Folder {
    folder: tempfile::TempDir,
}

impl Folder {
    pub fn new() -> Self {
        Folder {
            folder: tempfile::tempdir().unwrap(),
        }
    }

    pub fn path(&self) -> &str {
        self.folder.path().to_str().expect("a path that is text")
    }

    pub fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.folder.path().join(name)).unwrap()
    }

    pub fn write(&self, name: &str, text: &str) {
        std::fs::write(self.folder.path().join(name), text).unwrap();
    }

    pub fn remove(&self, name: &str) {
        std::fs::remove_file(self.folder.path().join(name)).unwrap();
    }

    /// The text of every file in a folder, by name.
    pub fn read_all(&self, name: &str) -> HashMap<String, String> {
        let entries = std::fs::read_dir(self.folder.path().join(name)).unwrap();
        let read = |entry: std::io::Result<std::fs::DirEntry>| {
            let entry = entry.unwrap();
            let text = std::fs::read(entry.path()).unwrap();
            (
                entry.file_name().to_string_lossy().into_owned(),
                String::from_utf8_lossy(&text).into_owned(),
            )
        };
        entries.map(read).collect()
    }
}
