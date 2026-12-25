//! Strict Request input validation through the engine's own correlation of a run with its admission. From
//! packages/engine/test/request-submission-correlation-integration.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::launch::{CapturedLaunch, LaunchCheck, LaunchSelection, Launches, RecordedLaunch};
use orrery_admission::program::{RequestSubmissionOptions, RequestSubmissionService};
use orrery_auth::ownership::OwnershipStore;
use orrery_base::{OrreryError, Result, json, system_clock};
use orrery_control::request_submission::PrincipalSubmissionAuthority;
use orrery_engine::executors::builtin_executors;
use orrery_engine::orchestrator::Orchestrator;
use orrery_model::submission::{SubmissionAuthority, SubmissionResult, SubmissionService as _};
use orrery_model::{OrreryEventPayload, SubmissionCommand};
use orrery_plan::FileAdmissionStore;
use orrery_run::generation::WorkflowIdentity;
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _, StartRunOptions};
use orrery_store::file_stores;
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

use crate::support::{Live, actor, authorizer, engine_for, principal};

/// Refuses an input that it does not name, so an admission may add none of its own.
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

#[derive(Clone, Copy, PartialEq)]
enum Crash {
    Never,
    BeforeRoot,
    AfterRoot,
}

/// The launches of a daemon that stops at the root of the next run.
struct Crashing {
    launches: Rc<dyn Launches>,
    next: Rc<Cell<Crash>>,
    /// The run that has its root.
    root: Rc<RefCell<Option<String>>>,
}

struct Launch {
    captured: Rc<dyn CapturedLaunch>,
    next: Rc<Cell<Crash>>,
    root: Rc<RefCell<Option<String>>>,
}

impl Crashing {
    fn watch(&self, captured: Rc<dyn CapturedLaunch>) -> Rc<dyn CapturedLaunch> {
        Rc::new(Launch {
            captured,
            next: self.next.clone(),
            root: self.root.clone(),
        })
    }
}

#[async_trait(?Send)]
impl Launches for Crashing {
    async fn capture_launch(&self, selection: LaunchSelection) -> Result<Rc<dyn CapturedLaunch>> {
        Ok(self.watch(self.launches.capture_launch(selection).await?))
    }
    async fn restore_launch(&self, recorded: RecordedLaunch, request_id: &str) -> Result<Rc<dyn CapturedLaunch>> {
        Ok(self.watch(self.launches.restore_launch(recorded, request_id).await?))
    }
    async fn restore_direct_launch(&self, recorded: RecordedLaunch) -> Result<Rc<dyn CapturedLaunch>> {
        self.launches.restore_direct_launch(recorded).await
    }
}

#[async_trait(?Send)]
impl CapturedLaunch for Launch {
    fn generation_id(&self) -> &str {
        self.captured.generation_id()
    }
    fn workflow(&self) -> &WorkflowIdentity {
        self.captured.workflow()
    }
    async fn validate_start_run(&self, options: StartRunOptions) -> Result<LaunchCheck> {
        self.captured.validate_start_run(options).await
    }
    async fn start_run(&self, options: StartRunOptions) -> Result<String> {
        let crash = self.next.replace(Crash::Never);
        if crash == Crash::BeforeRoot {
            return Err(OrreryError::plain("crash at root publication"));
        }
        let run_id = self.captured.start_run(options).await?;
        self.root.replace(Some(run_id.clone()));
        if crash == Crash::AfterRoot {
            return Err(OrreryError::plain("crash at root publication"));
        }
        Ok(run_id)
    }
}

/// One process over the store in `dir`.
struct Daemon {
    orchestrator: Rc<Orchestrator>,
    service: RequestSubmissionService,
    authority: Rc<dyn SubmissionAuthority>,
    root: Rc<RefCell<Option<String>>>,
}

async fn daemon(dir: &TempWorkspace, crash: Crash) -> Daemon {
    let path = dir.path().to_str().unwrap();
    let stores = file_stores(path, None, None).unwrap();
    let (orchestrator, launches) = engine_for(stores, PROGRAM, builtin_executors()).await;
    let root = Rc::new(RefCell::new(None));
    let service = RequestSubmissionService::new(RequestSubmissionOptions {
        stores: orchestrator.stores().clone(),
        clock: system_clock(),
        admissions: Rc::new(FileAdmissionStore::new(path)),
        launches: Rc::new(Crashing {
            launches,
            next: Rc::new(Cell::new(crash)),
            root: root.clone(),
        }),
        retries: None,
    });
    let owner = Live::new(principal(&actor().principal_id, &[]));
    owner.permit_submissions();
    let ownership = OwnershipStore::open(dir.path().join("ownership.json")).unwrap();
    Daemon {
        orchestrator,
        service: service.unwrap(),
        authority: Rc::new(PrincipalSubmissionAuthority {
            workspace_id: "workspace-test".into(),
            principal: owner.read(),
            authorizer: authorizer(ownership),
            actor: actor(),
        }),
        root,
    }
}

/// The run of a strict Request that was admitted when the first process stopped at `crash`.
async fn admitted(crash: Crash) {
    let dir = TempWorkspace::new();
    let first = daemon(&dir, crash).await;
    let command = SubmissionCommand {
        vars: Some([("token".to_owned(), json!("valid"))].into_iter().collect()),
        ..SubmissionCommand::new("Strict".into(), "Request".into())
    };
    let result = first
        .service
        .submit(command, first.authority.clone(), None)
        .await
        .unwrap();
    assert_eq!(
        matches!(result, SubmissionResult::Accepted { .. }),
        crash == Crash::Never,
        "{result:?}"
    );
    let admission_id = result.admission_id().to_owned();

    let peer = daemon(&dir, Crash::Never).await;
    let recovered = peer
        .service
        .reconcile(&admission_id, peer.authority.clone())
        .await
        .unwrap();
    let runs = peer.orchestrator.list_runs().await.unwrap();
    let root = first.root.take();
    if crash == Crash::AfterRoot {
        assert!(!matches!(recovered, SubmissionResult::Accepted { .. }), "{recovered:?}");
        assert_eq!(runs, [root.unwrap()]);
        return;
    }
    let SubmissionResult::Accepted { run_id, .. } = recovered else {
        panic!("not accepted: {recovered:?}")
    };
    if let Some(root) = root {
        assert_eq!(run_id, root);
    }
    assert_eq!(runs, [run_id.as_str()]);
    let stores = peer.orchestrator.stores();
    let events = stores.events.read(&run_id).await.unwrap();
    let OrreryEventPayload::RunCreated(created) = &events[0].payload else {
        panic!("a run starts with run.created: {:?}", events[0])
    };
    assert_eq!(created.request_admission_id.as_ref(), Some(&admission_id));
    assert!(events[0].execution_payload_ref.is_some());
    let inputs = stores.execution.get_inputs(&run_id).await.unwrap().unwrap();
    assert!(!inputs.vars.contains_key("__orcaAdmissionId")); // rename-keep: persisted name kept on purpose
}

#[test]
fn uses_native_correlation_for_a_strict_admission_and_after_a_crash_at_its_root() {
    for crash in [Crash::Never, Crash::BeforeRoot, Crash::AfterRoot] {
        local(admitted(crash));
    }
}
