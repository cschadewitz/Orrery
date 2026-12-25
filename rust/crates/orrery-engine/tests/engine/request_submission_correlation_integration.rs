//! Strict checks of a Request's inputs, through the correlation that the engine itself writes into a
//! run's creation. From packages/engine/test/request-submission-correlation-integration.test.ts and
//! request-submission-fixture.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::configuration_generation::ConfigurationGenerations;
use orrery_admission::launch::{CapturedLaunch, LaunchCheck, LaunchSelection, Launches, RecordedLaunch};
use orrery_admission::program::{RequestSubmissionOptions, RequestSubmissionService};
use orrery_base::{ErrorCode, JsonObject, OrreryError, Result, json};
use orrery_core::workflow::workflow_revision;
use orrery_engine::orchestrator::Orchestrator;
use orrery_js::json::from_value;
use orrery_model::submission::{RunAdmissionVerifier, SubmissionAuthority, SubmissionResult, SubmissionService as _};
use orrery_model::{MutationActor, OrreryEventPayload, SubmissionCommand};
use orrery_plan::FileAdmissionStore;
use orrery_run::generation::{GenerationMaterial, WorkflowIdentity};
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _, StartRunOptions};
use orrery_store::{Stores, file_stores};
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

use crate::generations::boot;
use crate::support::{Engine, workflow};

const PROGRAM: &str = r#"
id: program
name: Program
version: "1"
inputSchema:
  unknown: reject
  fields:
    request: { type: object }
    capturedGeneration: { type: string }
    token: { type: string, sensitive: false }
start: s
nodes:
  s: { type: start }
  e: { type: end }
edges: [{ from: s, to: e }]
"#;

/// Where the first start of a run crashes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Crash {
    BeforeRoot,
    AfterRoot,
}

/// The program's launches under the current configuration.
struct ProgramLaunches {
    orchestrator: Rc<Orchestrator>,
    generations: Rc<ConfigurationGenerations>,
    /// Taken by the first start.
    crash: Rc<Cell<Option<Crash>>>,
    /// The run that a start created before it crashed.
    root: Rc<RefCell<Option<String>>>,
}

#[async_trait(?Send)]
impl Launches for ProgramLaunches {
    async fn capture_launch(&self, selection: LaunchSelection) -> Result<Rc<dyn CapturedLaunch>> {
        let material = match &selection.expected_config_generation {
            Some(expected) => self.generations.restore(expected).await?,
            None => self.generations.current(),
        };
        let options = StartRunOptions {
            workflow_id: Some(selection.workflow_id.unwrap_or_else(|| "program".to_owned())),
            workflow_version: selection.workflow_version,
            expected_workflow_revision: selection.expected_workflow_revision,
            ..StartRunOptions::default()
        };
        let checked = (self.orchestrator)
            .validate_start_run(&options, Some(material.clone()))
            .await?;
        let definition = checked.definition;
        Ok(Rc::new(ProgramLaunch {
            orchestrator: self.orchestrator.clone(),
            workflow: WorkflowIdentity {
                id: definition.id.clone(),
                version: definition.version.clone(),
                revision: workflow_revision(&definition),
            },
            material,
            crash: self.crash.clone(),
            root: self.root.clone(),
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
        unreachable!("no test here admits a run directly")
    }
}

struct ProgramLaunch {
    orchestrator: Rc<Orchestrator>,
    material: Rc<GenerationMaterial>,
    workflow: WorkflowIdentity,
    crash: Rc<Cell<Option<Crash>>>,
    root: Rc<RefCell<Option<String>>>,
}

impl ProgramLaunch {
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
impl CapturedLaunch for ProgramLaunch {
    fn generation_id(&self) -> &str {
        &self.material.snapshot.id
    }

    fn workflow(&self) -> &WorkflowIdentity {
        &self.workflow
    }

    fn takes_reserved_run_ids(&self) -> bool {
        false
    }

    async fn validate_start_run(&self, options: StartRunOptions) -> Result<LaunchCheck> {
        let options = self.pinned(options);
        let supplied = Some(self.material.clone());
        let checked = self.orchestrator.validate_start_run(&options, supplied).await?;
        Ok(LaunchCheck {
            git_ref_object: checked.git_ref_object,
        })
    }

    async fn start_run(&self, options: StartRunOptions) -> Result<String> {
        let mut options = self.pinned(options);
        let mut vars = JsonObject::from_iter([("capturedGeneration".to_owned(), "fixture-generation-1".into())]);
        vars.extend(options.vars.take().unwrap_or_default());
        options.vars = Some(vars);
        let crash = self.crash.take();
        if crash != Some(Crash::BeforeRoot) {
            let started = self
                .orchestrator
                .start_run(options, Some(self.material.clone()))
                .await?;
            if crash.is_none() {
                return Ok(started);
            }
            self.root.replace(Some(started));
        }
        Err(OrreryError::plain("crash at root publication"))
    }
}

/// An owner whose runs are written beside the generations.
struct Owner {
    actor: MutationActor,
    stores: Rc<Stores>,
}

impl Owner {
    async fn owns(&self, run_id: &str) -> Result<Option<bool>> {
        let owner = self.stores.execution.get_generation(&owner_key(run_id)).await?;
        Ok(owner.map(|owner| owner["principalId"] == "owner"))
    }
}

fn owner_key(run_id: &str) -> String {
    format!("fixture-owner:{run_id}")
}

fn unowned() -> OrreryError {
    OrreryError::new(ErrorCode::RunState, "ownership unavailable")
}

#[async_trait(?Send)]
impl SubmissionAuthority for Owner {
    fn workspace_id(&self) -> &str {
        "workspace-test"
    }

    fn actor(&self) -> &MutationActor {
        &self.actor
    }

    async fn authorize(&self, _: &SubmissionCommand) -> Result<()> {
        Ok(())
    }

    async fn on_run_admitted(&self, run_id: &str) -> Result<()> {
        let owner = json!({ "principalId": "owner" });
        match self.owns(run_id).await? {
            None => self.stores.execution.put_generation(&owner_key(run_id), owner).await,
            Some(true) => Ok(()),
            Some(false) => Err(unowned()),
        }
    }

    fn verifier(&self) -> Option<&dyn RunAdmissionVerifier> {
        Some(self)
    }
}

#[async_trait(?Send)]
impl RunAdmissionVerifier for Owner {
    async fn verify_run_admitted(&self, run_id: &str) -> Result<()> {
        match self.owns(run_id).await? {
            Some(true) => Ok(()),
            _ => Err(unowned()),
        }
    }
}

/// One process: an engine and a submission service over the files in a folder.
struct Process {
    orchestrator: Rc<Orchestrator>,
    service: RequestSubmissionService,
    authority: Rc<Owner>,
    /// The run that a start created before it crashed.
    root: Rc<RefCell<Option<String>>>,
}

impl Process {
    async fn open(folder: &str, crash: Option<Crash>) -> Self {
        let definition = workflow(PROGRAM);
        let engine = Engine::with([definition.clone()], |options| {
            options.stores = file_stores(folder, None, None).unwrap();
            options.clock = None;
        });
        let config = json!({ "agents": [], "program": { "workflow": "program", "itemWorkflow": "program" } });
        let generations = boot(&engine, &[definition], &config, "fixture").await;
        let orchestrator = engine.orchestrator;
        let stores = orchestrator.stores().clone();
        let root = Rc::new(RefCell::new(None));
        let service = RequestSubmissionService::new(RequestSubmissionOptions {
            stores: stores.clone(),
            clock: orchestrator.clock().clone(),
            admissions: Rc::new(FileAdmissionStore::new(folder)),
            launches: Rc::new(ProgramLaunches {
                orchestrator: orchestrator.clone(),
                generations,
                crash: Rc::new(Cell::new(crash)),
                root: root.clone(),
            }),
            retries: None,
        });
        Process {
            orchestrator,
            service: service.unwrap(),
            authority: Rc::new(Owner {
                actor: MutationActor {
                    credential_id: Some("credential-test".to_owned()),
                    ..MutationActor::new("owner".to_owned())
                },
                stores,
            }),
            root,
        }
    }

    async fn submit(&self) -> SubmissionResult {
        let command = json!({ "title": "Strict", "body": "Request", "vars": { "token": "valid" } });
        let command: SubmissionCommand = from_value(command).unwrap();
        let submitted = self.service.submit(command, self.authority.clone(), None);
        submitted.await.unwrap()
    }

    async fn reconcile(&self, admission_id: &str) -> SubmissionResult {
        let recovered = self.service.reconcile(admission_id, self.authority.clone());
        recovered.await.unwrap()
    }

    async fn runs(&self) -> Vec<String> {
        self.orchestrator.list_runs().await.unwrap()
    }
}

fn incomplete(result: &SubmissionResult) -> &str {
    let SubmissionResult::RecoverableFailure { admission_id, .. } = result else {
        panic!("not a recoverable failure: {result:?}");
    };
    admission_id
}

/// The admission recovers as one run whose creation names it, in the payload that only the protected
/// store holds.
async fn assert_correlated(peer: &Process, admission_id: &str) {
    let recovered = peer.reconcile(admission_id).await;
    let SubmissionResult::Accepted { run_id, .. } = &recovered else {
        panic!("not accepted: {recovered:?}");
    };
    assert_eq!(peer.runs().await, [run_id.as_str()]);
    let stores = peer.orchestrator.stores();
    let created = stores.events.read(run_id).await.unwrap().remove(0);
    let OrreryEventPayload::RunCreated(payload) = &created.payload else {
        panic!("not a creation: {created:?}");
    };
    assert_eq!(payload.request_admission_id.as_deref(), Some(admission_id));
    assert!(created.execution_payload_ref.is_some());
    let inputs = stores.execution.get_inputs(run_id).await.unwrap().unwrap();
    assert!(!inputs.vars.contains_key("__orcaAdmissionId")); // rename-keep: persisted name kept on purpose
}

#[test]
fn uses_the_engines_correlation_for_strict_initial_admission() {
    local(async {
        let dir = TempWorkspace::new();
        let folder = dir.path().to_str().unwrap();
        let submitted = Process::open(folder, None).await.submit().await;
        let SubmissionResult::Accepted { admission_id, .. } = &submitted else {
            panic!("not accepted: {submitted:?}");
        };
        assert_correlated(&Process::open(folder, None).await, admission_id).await;
    });
}

#[test]
fn uses_the_engines_correlation_for_strict_admission_that_crashed_before_the_root() {
    local(async {
        let dir = TempWorkspace::new();
        let folder = dir.path().to_str().unwrap();
        let submitted = Process::open(folder, Some(Crash::BeforeRoot)).await.submit().await;
        let admission_id = incomplete(&submitted);
        assert_correlated(&Process::open(folder, None).await, admission_id).await;
    });
}

#[test]
fn does_not_adopt_a_root_that_a_crash_left_behind() {
    local(async {
        let dir = TempWorkspace::new();
        let folder = dir.path().to_str().unwrap();
        let first = Process::open(folder, Some(Crash::AfterRoot)).await;
        let submitted = first.submit().await;
        let admission_id = incomplete(&submitted);
        let root = first.root.take().expect("a run");
        let peer = Process::open(folder, None).await;
        incomplete(&peer.reconcile(admission_id).await);
        assert_eq!(peer.runs().await, [root]);
    });
}
