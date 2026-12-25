//! Real scoped admission, captured providers, leases and continuation receipts over a disposable Git
//! repository. From packages/daemon/test/owned-root-attachment.test.ts.

// Only Linux gives a root run a worktree that it owns.
#![cfg(target_os = "linux")]

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::admission_execution::read_admission_execution_status;
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Grant, Permission, ResourceScope, RunScope};
use orrery_auth::{Authorizer, AuthorizerOptions, EngineSource};
use orrery_base::{ErrorCode, OrreryError, Result, json, silent_logger, system_clock};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{AgentSession, OpenSessionOptions, TurnResult};
use orrery_control::admission_retry::PrincipalAdmissionAuthority;
use orrery_control::continuation_admission::{
    ContinuationAccess, ContinuationAdmissionModel, ContinuationAdmissionOptions, ContinuationExecution,
};
use orrery_control::execution_runtime::{DaemonExecutionRuntime, ExecutionRuntimeOptions};
use orrery_control::principals::LivePrincipal;
use orrery_control::request_submission::ResumeAuthority;
use orrery_daemon::bootstrap::{App, bootstrap};
use orrery_daemon::config_file::{LoadedConfig, parse_config};
use orrery_daemon::launch::Launch;
use orrery_daemon::store_opening::StoreOpening;
use orrery_engine::orchestrator::Orchestrator;
use orrery_js::json::to_value;
use orrery_model::admission_retry::{AdmissionRetryFaults, RetryOptions};
use orrery_model::continuation_admission::{ContinuationCommand, ContinuationDecision};
use orrery_model::submission::{DirectAdmissionCommand, DirectAdmissionResult};
use orrery_model::{MutationActor, OrreryEvent, OrreryEventType, RunState, RunStatus, Workspace};
use orrery_run::live_input::Execute;
use orrery_run::model::GitRefAllowance;
use orrery_run::orchestrator::{
    Orchestrator as _, OrchestratorControl as _, SessionFactory, SessionOrigin, run_lease_resource,
};
use orrery_run::workspace::{ForkWorkspaceInput, ProvisionInput, WorkspaceProvider};
use orrery_store::admission_retry_store::{FileRetryClaimStore, RetryClaimStoreOptions};
use orrery_store::{
    ContinuationLocatorStoreOptions, FileContinuationLocatorStore, FileLeaseStore, LeaseRequest, LeaseStore,
    StoreBackend, execution_events,
};
use orrery_testkit::{FakeSession, TempWorkspace, assert_includes, local};
use pretty_assertions::assert_eq;

const OWNED: &str = "
id: owned
name: Owned
start: start
nodes:
  start: {type: start}
  gate: {type: gate, question: Go?, options: [go]}
  work: {type: agent, agent: local-agent, prompt: go}
  end: {type: end}
edges:
  - {from: start, to: gate}
  - {from: gate, to: work}
  - {from: work, to: end}
";

/// What the provider answers for a workspace whose registration is not the one it made.
const REFUSED: &str = "Owned root workspace is unavailable; inspect its original provisioning receipt";

const WORKSPACE_ID: &str = "owned-workspace";

fn git(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git").args(args).current_dir(cwd).output().unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn text(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}

/// Opens an agent that ends each turn at once, and counts how often it is asked to.
#[derive(Default)]
struct Sessions {
    opened: Cell<usize>,
}

#[async_trait(?Send)]
impl SessionFactory for Sessions {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        self.opened.set(self.opened.get() + 1);
        let mut session = FakeSession::new("session", &options.agent.id);
        session.cwd = options.cwd;
        session.on_prompt = Some(Box::new(|_, _| {
            Box::pin(async { Ok(TurnResult::new(StopReason::EndTurn, 1)) })
        }));
        // Its connection never ends.
        session.on_close = Some(Box::new(|| Ok(())));
        Ok(Rc::new(session))
    }
}

/// How the run's lease stood each time its workspace was checked.
struct Fence {
    leases: Rc<dyn LeaseStore>,
    /// Another writer over the same store, which soon gives up.
    contender: FileLeaseStore,
    resource: String,
    checks: RefCell<Vec<(bool, bool)>>,
}

impl Fence {
    /// Observe the real mutation fence, not just the existence of a lease file: while a mutation holds it,
    /// another writer is not even told who has the lease.
    async fn observe(&self) -> Result<()> {
        let leased = self.leases.get(&self.resource).await?.is_some();
        let request = LeaseRequest {
            resource: self.resource.clone(),
            holder: "contender".to_owned(),
            ttl_ms: None,
            note: None,
        };
        let kept_out = self.contender.acquire(request).await;
        let fenced = kept_out.is_err_and(|error| error.is(ErrorCode::StoreLockTimeout));
        self.checks.borrow_mut().push((leased, fenced));
        Ok(())
    }
}

/// The provider of the run's own generation, whose checks of a workspace are watched.
struct Watched {
    provider: Rc<dyn WorkspaceProvider>,
    fence: Rc<Fence>,
}

#[async_trait(?Send)]
impl WorkspaceProvider for Watched {
    fn name(&self) -> &str {
        self.provider.name()
    }
    async fn provision(&self, input: ProvisionInput) -> Result<Workspace> {
        self.provider.provision(input).await
    }
    async fn check_ref(&self, git_ref: &str, allowed: Option<&GitRefAllowance>) -> Option<Result<String>> {
        self.provider.check_ref(git_ref, allowed).await
    }
    async fn fork_workspace(&self, input: ForkWorkspaceInput) -> Option<Result<Workspace>> {
        self.provider.fork_workspace(input).await
    }
    async fn validate(&self, workspace: &Workspace) -> Result<()> {
        self.fence.observe().await?;
        self.provider.validate(workspace).await
    }
    async fn release(&self, workspace: &Workspace) -> Result<()> {
        self.provider.release(workspace).await
    }
}

/// The daemon's execution runtime, which every attachment of a continuation goes through, and how each
/// attachment ended.
struct Attachments {
    runtime: Rc<DaemonExecutionRuntime>,
    ended: RefCell<Vec<std::result::Result<RunStatus, String>>>,
}

#[async_trait(?Send)]
impl ContinuationExecution for Attachments {
    async fn check_resume_authority(&self, run_id: &str, authority: ResumeAuthority) -> Result<()> {
        self.runtime.check_resume_authority(run_id, authority).await
    }

    async fn with_resume_authority(
        &self,
        run_id: &str,
        authority: ResumeAuthority,
        operation: Execute<'_>,
    ) -> Result<RunState> {
        let attach: Execute<'_> = Box::new(move || {
            Box::pin(async move {
                let ended = operation().await;
                let how = ended.as_ref().map(|state| state.run.status);
                let how = how.map_err(|error| error.message().to_owned());
                self.ended.borrow_mut().push(how);
                ended
            })
        });
        ContinuationExecution::with_resume_authority(&*self.runtime, run_id, authority, attach).await
    }
}

struct Fixture {
    app: App,
    orchestrator: Rc<Orchestrator>,
    run_id: String,
    /// The run's own worktree.
    cwd: PathBuf,
    sessions: Rc<Sessions>,
    runtime: Rc<DaemonExecutionRuntime>,
    attachments: Rc<Attachments>,
    model: Rc<ContinuationAdmissionModel>,
    access: ContinuationAccess,
    fence: Rc<Fence>,
    /// The receipt of the worktree, and what it said after admission.
    receipt: (PathBuf, String),
    _dir: TempWorkspace,
}

/// `parseOrreryConfig(..)` over `dir`, with no file behind it.
fn configured(dir: &TempWorkspace) -> LoadedConfig {
    let config = json!({
        "storeDir": "store",
        "workflows": ["*.yaml"],
        "templates": [],
        "agents": [{ "id": "local-agent", "command": "unused" }],
        "workspace": { "provider": "git-worktree", "repo": "repo", "worktreeRoot": "trees", "isolateRoots": true },
    });
    LoadedConfig {
        config: parse_config(&config).unwrap(),
        config_dir: text(dir.path()),
        config_file: None,
    }
}

impl Fixture {
    async fn new() -> Self {
        let dir = TempWorkspace::new();
        let repo = dir.join("repo");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        let author = ["-c", "user.name=test", "-c", "user.email=test@example.invalid"];
        git(
            &repo,
            &[&author[..], &["commit", "--allow-empty", "-qm", "base"]].concat(),
        );
        dir.write("owned.yaml", OWNED);
        let store = StoreOpening {
            backend: StoreBackend::File,
            read_only: false,
            writer: None,
            registration: None,
            status: None,
        };
        // Every gate of the daemon's parks: its human input is `PausingHumanInput`.
        let app = bootstrap(&configured(&dir), &Launch::default(), &store, silent_logger()).await;
        let app = app.unwrap();
        let orchestrator = app.orchestrator.clone();
        let sessions = Rc::new(Sessions::default());
        orchestrator.session_factory.set(sessions.clone());

        let credentials = Rc::new(CredentialStore::open(dir.join("credentials.json")).unwrap());
        let issued = credentials.issue(IssueOptions {
            principal: "alice".to_owned(),
            permissions: Some(vec![
                Permission::RunsRead,
                Permission::ArtifactsRead,
                Permission::WorkflowsRead,
                Permission::RunsStart,
                Permission::RunsControl,
                Permission::InputsAnswer,
            ]),
            scope: Some(ResourceScope {
                workflows: Grant::Only(vec!["owned".to_owned()]),
                runs: RunScope::Owned,
                plans: None,
            }),
            ..IssueOptions::default()
        });
        let credential_id = issued.await.unwrap().credential.id;
        let current: LivePrincipal = {
            let (credentials, credential_id) = (credentials.clone(), credential_id.clone());
            Rc::new(move || {
                let principal = credentials.current(&credential_id);
                let principal = principal.map_err(|_| OrreryError::plain("fixture credential unavailable"));
                Box::pin(async { principal })
            })
        };
        let ownership = OwnershipStore::open(dir.join("ownership.json")).unwrap();
        let engine = EngineSource::new(orchestrator.clone());
        let authorizer = Authorizer::new(AuthorizerOptions::new(engine, ownership.clone()));
        let authority = PrincipalAdmissionAuthority {
            workspace_id: WORKSPACE_ID.to_owned(),
            actor: MutationActor {
                credential_id: Some(credential_id),
                ..MutationActor::new("alice".to_owned())
            },
            principal: current.clone(),
            authorizer: authorizer.clone(),
        };
        let runtime = DaemonExecutionRuntime::new(ExecutionRuntimeOptions {
            instance_id: "test".to_owned(),
            workspace_id: Some(WORKSPACE_ID.to_owned()),
            orchestrator: orchestrator.clone(),
            credentials,
            ownership,
            revalidate_ms: None,
        });
        let runtime = Rc::new(runtime.unwrap());
        orchestrator.live_input.set(Some(runtime.clone()));
        orchestrator.admission_execution.set(Some(runtime.clone()));
        let command = DirectAdmissionCommand {
            workflow_id: "owned".to_owned(),
            ..DirectAdmissionCommand::default()
        };
        let direct = &app.direct_admissions;
        let admitted = direct.admit_run(&command, RetryOptions::keyed("root"), Rc::new(authority));
        let admitted = admitted.await.unwrap();
        let Some(DirectAdmissionResult::Accepted { run_id, .. }) = admitted.result() else {
            panic!("not admitted: {admitted:?}")
        };
        let run_id = run_id.clone();

        let store_dir = text(&dir.join("store"));
        let fence = Rc::new(Fence {
            leases: orchestrator.stores().leases.clone(),
            contender: FileLeaseStore::new(&store_dir, system_clock()).with_lock_timeout(20),
            resource: run_lease_resource(&run_id),
            checks: RefCell::default(),
        });
        let make_provider = orchestrator.generation_workspace_provider.get().unwrap();
        let watching = fence.clone();
        orchestrator
            .generation_workspace_provider
            .set(Some(Rc::new(move |generation| {
                let (provider, fence) = (make_provider(generation)?, watching.clone());
                Ok(Rc::new(Watched { provider, fence }))
            })));
        let cwd = PathBuf::from(orchestrator.get_state(&run_id).await.unwrap().run.workspace.cwd);
        let receipt = repo.join(format!(".git/orca-root-workspaces/{run_id}.json")); // rename-keep: persisted name kept on purpose
        let received = fs::read_to_string(&receipt).unwrap();
        fs::write(cwd.join("partial"), "keep work").unwrap();

        let attachments = Rc::new(Attachments {
            runtime: runtime.clone(),
            ended: RefCell::default(),
        });
        let execution = orchestrator.stores().execution.clone();
        // The retry journal that the application keeps in this store.
        let retries = FileRetryClaimStore::new(RetryClaimStoreOptions {
            store_dir: store_dir.clone(),
            execution: execution.clone(),
            faults: Rc::new(AdmissionRetryFaults),
            limits: None,
            lock_timeout_ms: None,
        });
        let model = ContinuationAdmissionModel::new(ContinuationAdmissionOptions {
            runtime_activity: None,
            claims: app.retries.clone(),
            orchestrator: orchestrator.clone(),
            locators: Rc::new(FileContinuationLocatorStore::new(ContinuationLocatorStoreOptions {
                store_dir,
                execution,
                retries: Rc::new(retries.unwrap()),
                lock_timeout_ms: None,
            })),
            // Only what a test asks for attaches a continuation.
            schedule: Some(Rc::new(drop)),
            execution_runtime: attachments.clone(),
        });
        Fixture {
            app,
            orchestrator,
            run_id,
            cwd,
            sessions,
            runtime,
            attachments,
            model: model.unwrap(),
            access: ContinuationAccess {
                current,
                workspace_id: WORKSPACE_ID.to_owned(),
                authorizer,
                execution_authority: None,
            },
            fence,
            receipt: (receipt, received),
            _dir: dir,
        }
    }

    async fn status(&self) -> RunStatus {
        self.orchestrator.get_state(&self.run_id).await.unwrap().run.status
    }

    async fn events(&self) -> Vec<OrreryEvent> {
        self.orchestrator.stores().events.read(&self.run_id).await.unwrap()
    }

    /// How often the run has an event of this type.
    async fn count(&self, wanted: OrreryEventType) -> usize {
        let events = self.events().await;
        events.iter().filter(|event| event.event_type() == wanted).count()
    }

    /// Whether anything was written down of the run's one first start: an attempt, or a start.
    async fn first_start_evidence(&self) -> [bool; 2] {
        let execution = &self.orchestrator.stores().execution;
        let mut found = [false; 2];
        for (found, what) in found.iter_mut().zip(["attempt", "start"]) {
            let key = format!("admission-execution-{what}:{}", self.run_id);
            *found = execution.get_generation(&key).await.unwrap().is_some();
        }
        found
    }

    /// The worktree, its receipt and the work in it are as they were, nobody holds the run and there is no
    /// other. Its workspace was checked `checks` times, always as the run's writer.
    async fn assert_retained(&self, checks: usize) {
        let (receipt, received) = &self.receipt;
        assert_eq!(fs::read_to_string(receipt).unwrap(), *received);
        assert_eq!(fs::read_to_string(self.cwd.join("partial")).unwrap(), "keep work");
        let lease = self.fence.leases.get(&self.fence.resource).await.unwrap();
        assert_eq!(lease, None);
        assert_eq!(
            self.orchestrator.list_runs().await.unwrap(),
            std::slice::from_ref(&self.run_id)
        );
        assert_eq!(*self.fence.checks.borrow(), vec![(true, true); checks]);
    }

    async fn close(self) {
        self.model.drain().await;
        self.runtime.close();
        self.app.close().await;
    }
}

/// What of the worktree is not as the provider registered it.
#[derive(Clone, Copy)]
enum Changed {
    Branch,
    Registration,
}

impl Changed {
    /// Change it, and give what puts it back.
    fn make(self, cwd: &Path) -> Box<dyn FnOnce()> {
        let cwd = cwd.to_owned();
        match self {
            Changed::Branch => {
                let original = git(&cwd, &["branch", "--show-current"]);
                git(&cwd, &["checkout", "-qb", "changed"]);
                Box::new(move || drop(git(&cwd, &["checkout", &original])))
            }
            Changed::Registration => {
                let path = Path::new(&git(&cwd, &["rev-parse", "--absolute-git-dir"])).join("gitdir");
                let original = fs::read_to_string(&path).unwrap();
                fs::write(&path, text(&cwd.join("missing/.git"))).unwrap();
                Box::new(move || fs::write(&path, original).unwrap())
            }
        }
    }
}

async fn refuses_admitted_root_before_consuming_first_start_evidence(changed: Changed) {
    let f = Fixture::new().await;
    let restore = changed.make(&f.cwd);
    let before = f.events().await;
    let refused = f.orchestrator.run(&f.run_id).await.unwrap_err();
    assert_eq!(refused.message(), REFUSED);
    assert_eq!(f.events().await, before);
    assert_eq!(f.status().await, RunStatus::Created);
    let admission = read_admission_execution_status(f.orchestrator.stores(), &f.run_id).await;
    assert_eq!(admission.state(), "ready");
    assert_eq!(f.first_start_evidence().await, [false, false]);
    assert_eq!(f.sessions.opened.get(), 0);
    f.assert_retained(1).await;
    restore();
    let parked = f.orchestrator.run(&f.run_id).await.unwrap();
    assert_eq!(parked.run.status, RunStatus::Paused);
    assert_eq!(f.count(OrreryEventType::RunStarted).await, 1);
    assert_eq!(f.first_start_evidence().await, [true, true]);
    // A consumed successful start still cannot be retried as ordinary first execution.
    let again = f.orchestrator.run(&f.run_id).await.unwrap_err();
    assert!(again.is(ErrorCode::RunState), "{again:?}");
    f.assert_retained(3).await;
    f.close().await;
}

#[test]
fn refuses_admitted_root_with_changed_branch_before_consuming_first_start_evidence() {
    local(refuses_admitted_root_before_consuming_first_start_evidence(
        Changed::Branch,
    ));
}

#[test]
fn refuses_admitted_root_with_changed_registration_before_consuming_first_start_evidence() {
    local(refuses_admitted_root_before_consuming_first_start_evidence(
        Changed::Registration,
    ));
}

async fn blocks_paused_owned_continuation_before_attachment_then_reconciles_the_same_intent(changed: Changed) {
    let f = Fixture::new().await;
    let parked = f.orchestrator.run(&f.run_id).await.unwrap();
    assert_eq!(parked.run.status, RunStatus::Paused);
    let expected_boundary = f.model.expected_boundary(&f.run_id, f.access.clone()).await;
    let inputs = f.orchestrator.pending_inputs(Some(&f.run_id), None).await.unwrap();
    let command = ContinuationCommand {
        run_id: f.run_id.clone(),
        expected_boundary: expected_boundary.unwrap().unwrap(),
        decision: Some(ContinuationDecision {
            request_id: inputs[0].id.clone(),
            option_id: "go".to_owned(),
            note: None,
        }),
    };
    let retry = RetryOptions::keyed("continue");
    let admitted = f.model.admit(command, retry, f.access.clone()).await.unwrap();
    let id = &admitted.result().expect("a resolved admission").continuation_id;
    let restore = changed.make(&f.cwd);
    let blocked = f.model.reconcile(id, f.access.clone()).await.unwrap();
    assert_includes(&blocked, json!({ "state": "blocked", "continuationId": id }));
    f.model.drain().await;
    assert_eq!(*f.attachments.ended.borrow(), [Err(REFUSED.to_owned())]);
    let execution = &f.orchestrator.stores().execution;
    let events = execution_events(f.events().await, &**execution).await.unwrap();
    let entries: Vec<_> = events
        .iter()
        .filter(|event| event.event_type() == OrreryEventType::ContinuationRecorded)
        .map(|event| to_value(event)["payload"].clone())
        .collect();
    let dispatches: Vec<_> = entries.iter().map(|entry| entry["entry"]["dispatch"].clone()).collect();
    assert_eq!(dispatches, ["needed", "needed"]);
    let decided = entries.iter().filter(|entry| entry.get("decision").is_some());
    assert_eq!(decided.count(), 1);
    assert_eq!(f.count(OrreryEventType::RunResumed).await, 0);
    assert_eq!(f.status().await, RunStatus::Paused);
    assert_eq!(f.sessions.opened.get(), 0);
    f.assert_retained(2).await;
    restore();
    let accepted = f.model.reconcile(id, f.access.clone()).await.unwrap();
    assert_includes(&accepted, json!({ "state": "accepted", "continuationId": id }));
    f.model.drain().await;
    let settled = f.model.inspect(id, f.access.clone()).await.unwrap();
    assert_includes(&settled, json!({ "state": "settled", "continuationId": id }));
    assert_eq!(
        *f.attachments.ended.borrow(),
        [Err(REFUSED.to_owned()), Ok(RunStatus::Completed)]
    );
    assert_eq!(f.status().await, RunStatus::Completed);
    assert_eq!(f.sessions.opened.get(), 1);
    f.assert_retained(3).await;
    f.close().await;
}

#[test]
fn blocks_paused_owned_continuation_with_changed_branch_before_attachment_then_reconciles_the_same_intent() {
    local(blocks_paused_owned_continuation_before_attachment_then_reconciles_the_same_intent(Changed::Branch));
}

#[test]
fn blocks_paused_owned_continuation_with_changed_registration_before_attachment_then_reconciles_the_same_intent() {
    local(blocks_paused_owned_continuation_before_attachment_then_reconciles_the_same_intent(Changed::Registration));
}
