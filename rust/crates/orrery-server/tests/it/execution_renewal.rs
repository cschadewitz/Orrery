//! `packages/daemon/test/request-execution-renewal.test.ts`: admission recovery retains verified authority across a
//! daemon bootstrap rotation.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Permission, PresetName, RunScope};
use orrery_base::{ErrorCode, Json, OrreryError, Promise, Resolver, Result, Subscription, json};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_control::execution_runtime::{DaemonExecutionRuntime, ExecutionRuntimeOptions};
use orrery_control::request_submission::{
    ExecuteRun, RequestSubmissionModel, RequestSubmissionOptions, ResumeAuthority,
};
use orrery_engine::orchestrator::Orchestrator;
use orrery_js::json::{stringify, to_value};
use orrery_model::{MutationActor, OrreryEvent, OrreryEventInput, OrreryEventType, RunState, RunStatus};
use orrery_plan::FileAdmissionStore;
use orrery_reads::ReadModel;
use orrery_run::live_input::{ExecutionResumeAuthority, ExecutionResumeOrigin, LiveExecution as _};
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _};
use orrery_server::{DaemonHandle, start_daemon};
use orrery_store::{
    EventFilter, EventJournal, EventListener, EventObservations, EventRange, EventStore, EventSync, file_stores,
};
use orrery_testkit::{TempWorkspace, settle};
use pretty_assertions::assert_eq;

use crate::asking_agent::token_daemon;
use crate::harness::rpc;
use crate::security_harness::issue_only;
use crate::submission_fixture::Submissions;
use crate::support::run;

/// Says that a run is about to be completed, and waits before it is.
struct Hold {
    held: Resolver<()>,
    release: Promise<()>,
}

/// The event log of a boot whose run is held before its completion.
struct HeldLog {
    inner: Rc<dyn EventStore>,
    hold: Hold,
}

#[async_trait(?Send)]
impl EventStore for HeldLog {
    fn protects(&self) -> bool {
        self.inner.protects()
    }
    fn observations(&self) -> Option<&dyn EventObservations> {
        self.inner.observations()
    }
    fn event_sync(&self) -> Option<&dyn EventSync> {
        self.inner.event_sync()
    }
    fn journal(&self) -> Option<&dyn EventJournal> {
        self.inner.journal()
    }
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        if input.payload.event_type() == OrreryEventType::RunCompleted {
            self.hold.held.resolve(());
            self.hold.release.clone().await;
        }
        self.inner.append(input).await
    }
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.inner.read(run_id).await
    }
    async fn read_types(&self, run_id: &str, types: &[OrreryEventType]) -> Result<Vec<OrreryEvent>> {
        self.inner.read_types(run_id, types).await
    }
    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
        self.inner.read_range(run_id, range).await
    }
    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        self.inner.last_seq(run_id).await
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        self.inner.list_runs().await
    }
    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.inner.subscribe(listener, filter)
    }
}

/// The end of an execution: what the interpreter answered, or nothing where the boot drives no run.
type Completion = Result<Option<RunState>>;

/// The execution of one accepted Request.
#[derive(Clone)]
struct Dispatch {
    completed: Promise<Completion>,
    complete: Resolver<Completion>,
}

/// The executions of a boot, by run. The interpreter's own answer is kept, so a test waits for that, lease
/// release included, and not for a state that a client could read.
#[derive(Clone, Default)]
struct Dispatches {
    all: Rc<RefCell<HashMap<String, Dispatch>>>,
    /// How often a run was to be executed.
    executed: Rc<Cell<usize>>,
    failed: Rc<Cell<usize>>,
}

impl Dispatches {
    fn of(&self, run_id: &str) -> Dispatch {
        let mut all = self.all.borrow_mut();
        let dispatch = all.entry(run_id.to_owned()).or_insert_with(|| {
            let (completed, complete) = Promise::with_resolver();
            Dispatch { completed, complete }
        });
        dispatch.clone()
    }

    async fn completed(&self, run_id: &str) -> Option<RunState> {
        self.of(run_id).completed.await.unwrap()
    }
}

/// One daemon over the files of the fixture.
struct Boot {
    orchestrator: Rc<Orchestrator>,
    credentials: Rc<CredentialStore>,
    ownership: OwnershipStore,
    /// The id of the credential that the start of this daemon made, and its token.
    credential_id: String,
    token: String,
    runtime: Rc<DaemonExecutionRuntime>,
    dispatches: Dispatches,
    /// The runs that an answer said were accepted: their executions are waited for.
    accepted: RefCell<Vec<String>>,
    daemon: DaemonHandle,
}

struct Files {
    dir: TempWorkspace,
}

impl Files {
    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// `drives`: its daemon executes what it accepts. The other only accepts.
    async fn boot(&self, drives: bool, hold: Option<Hold>) -> Boot {
        let store_dir = self.path("store").to_str().unwrap().to_owned();
        let mut stores = file_stores(&store_dir, None, None).unwrap();
        if let Some(hold) = hold {
            let inner = stores.events.clone();
            stores.events = Rc::new(HeldLog { inner, hold });
        }
        let f = Submissions::over(stores, Rc::new(FileAdmissionStore::new(&store_dir))).await;
        let credentials = Rc::new(CredentialStore::open(self.path("credentials.json")).unwrap());
        let ownership = OwnershipStore::open(self.path("ownership.json")).unwrap();
        let owner = IssueOptions {
            principal: "owner".to_owned(),
            preset: Some(PresetName::Owner),
            ..IssueOptions::default()
        };
        let token_file = self.path("token");
        let credential_id = credentials.bootstrap(owner, &token_file).await.unwrap();
        let token = std::fs::read_to_string(&token_file).unwrap().trim().to_owned();
        let runtime = DaemonExecutionRuntime::new(ExecutionRuntimeOptions {
            instance_id: if drives { "new-boot" } else { "old-boot" }.to_owned(),
            workspace_id: Some("workspace-test".to_owned()),
            orchestrator: f.orchestrator.clone(),
            credentials: credentials.clone(),
            ownership: ownership.clone(),
            revalidate_ms: None,
        });
        let runtime = Rc::new(runtime.unwrap());
        f.orchestrator.live_input.set(Some(runtime.clone()));
        f.orchestrator.admission_execution.set(Some(runtime.clone()));

        let dispatches = Dispatches::default();
        let checks = runtime.clone();
        let failed = dispatches.clone();
        let model = RequestSubmissionModel::new(RequestSubmissionOptions {
            runtime_activity: None,
            orchestrator: None,
            service: f.service.clone(),
            retries: None,
            execute: execute(&f.orchestrator, &runtime, &dispatches, drives),
            check_resume_authority: Some(Rc::new(move |run_id, authority| {
                let checks = checks.clone();
                Box::pin(async move { checks.check_resume_authority(&run_id, authority).await })
            })),
            execution_failed: Rc::new(move |run_id, _| {
                failed.failed.set(failed.failed.get() + 1);
                let error = OrreryError::plain(format!("dispatch failed before {run_id} was executed"));
                failed.of(run_id).complete.resolve(Err(error));
            }),
            should_dispatch: None,
        });
        let reads = Rc::new(ReadModel::new(f.orchestrator.clone(), None));
        let control = ControlModel::new(ControlModelOptions {
            orchestrator: f.orchestrator.clone(),
            reads: reads.clone(),
            generations: None,
            permissions_file: None,
            config: None,
            clock: None,
        });
        let mut options = token_daemon(&f.orchestrator, &reads, control, &credentials, &ownership);
        options.sources.request_submissions = Some(Rc::new(model));
        options.sources.submission_workspace_id = Some("workspace-test".to_owned());
        Boot {
            daemon: start_daemon(options).await.unwrap(),
            orchestrator: f.orchestrator,
            credentials,
            ownership,
            credential_id,
            token,
            runtime,
            dispatches,
            accepted: RefCell::default(),
        }
    }
}

fn execute(
    orchestrator: &Rc<Orchestrator>,
    runtime: &Rc<DaemonExecutionRuntime>,
    dispatches: &Dispatches,
    drives: bool,
) -> ExecuteRun {
    let (orchestrator, runtime, dispatches) = (orchestrator.clone(), runtime.clone(), dispatches.clone());
    Rc::new(move |run_id: String, authority: ResumeAuthority| {
        dispatches.executed.set(dispatches.executed.get() + 1);
        let (orchestrator, runtime) = (orchestrator.clone(), runtime.clone());
        let dispatch = dispatches.of(&run_id);
        Box::pin(async move {
            let completion = if drives {
                let run = Box::new(|| Box::pin(orchestrator.run(&run_id)) as _);
                let state = runtime.with_resume_authority(&run_id, authority, run).await;
                state.map(Some)
            } else {
                Ok(None)
            };
            dispatch.complete.resolve(completion.clone());
            completion.map(drop)
        })
    })
}

impl Boot {
    async fn rpc_as(&self, token: &str, method: &str, params: Json) -> Json {
        let answer = rpc(&self.daemon, Some(token), method, params).await.json();
        if answer["result"]["state"] == json!("accepted") {
            let run_id = answer["result"]["runId"].as_str().unwrap();
            self.accepted.borrow_mut().push(run_id.to_owned());
        }
        answer
    }

    async fn status(&self, run_id: &str) -> RunStatus {
        self.orchestrator.get_state(run_id).await.unwrap().run.status
    }

    async fn events(&self, run_id: &str) -> Vec<OrreryEvent> {
        self.orchestrator.stores().events.read(run_id).await.unwrap()
    }

    async fn leases(&self) -> usize {
        self.orchestrator.list_leases().await.unwrap().len()
    }

    /// Accepted calls have already scheduled workers. A worker may still be inspecting durable evidence and not
    /// have reached its execution yet.
    async fn close(&self) {
        let accepted = self.accepted.take();
        for run_id in accepted {
            self.dispatches.completed(&run_id).await;
        }
        self.daemon.close().await.unwrap();
        self.runtime.close();
    }
}

/// A Request that one daemon accepted and never executed, and the daemon that came after it.
struct Fixture {
    files: Files,
    first: Boot,
    boot: Boot,
    /// What the first daemon answered, and its run.
    admitted: Json,
    run_id: String,
}

impl Fixture {
    async fn new() -> Self {
        Self::holding(None).await
    }

    async fn holding(hold: Option<Hold>) -> Self {
        let files = Files {
            dir: TempWorkspace::new(),
        };
        let first = files.boot(false, None).await;
        let command = json!({ "title": "Recover me", "body": "Original request" });
        let reply = first.rpc_as(&first.token, "requests.submit", command).await;
        assert_eq!(reply["ok"], json!(true), "{reply}");
        let admitted = reply["result"].clone();
        assert_eq!(admitted["state"], json!("accepted"), "{admitted}");
        let run_id = admitted["runId"].as_str().unwrap().to_owned();
        assert_eq!(first.dispatches.completed(&run_id).await, None);
        assert_eq!(first.dispatches.executed.get(), 1);
        assert_eq!(first.status(&run_id).await, RunStatus::Created);
        first.close().await;
        let boot = files.boot(true, hold).await;
        Fixture {
            files,
            first,
            boot,
            admitted,
            run_id,
        }
    }

    async fn reconcile(&self, token: &str) -> Json {
        let admission = json!({ "admissionId": self.admitted["admissionId"] });
        self.boot.rpc_as(token, "requests.reconcile", admission).await
    }

    /// The answer to a reconciliation by the owner, as the second daemon knows them.
    async fn reconciled(&self) {
        let answer = self.reconcile(&self.boot.token).await;
        assert_eq!(answer["ok"], json!(true), "{answer}");
        assert_eq!(answer["result"], self.admitted);
    }

    /// The run's execution to its end.
    async fn completed(&self) -> RunState {
        let state = self.boot.dispatches.completed(&self.run_id).await;
        state.expect("the interpreter's answer")
    }

    fn owner(&self, authorize: Authorize) -> Rc<Renewing> {
        let mut actor = MutationActor::new("owner".to_owned());
        actor.credential_id = Some(self.boot.credential_id.clone());
        let credentials = self.boot.credentials.clone();
        Rc::new(Renewing {
            actor,
            authorize,
            credentials,
        })
    }

    async fn close(self) {
        self.boot.close().await;
    }
}

enum Authorize {
    Allows,
    /// The credential is revoked while it is asked for.
    Revokes,
}

/// The owner's authority to resume the run, with the credential of the second daemon.
struct Renewing {
    actor: MutationActor,
    authorize: Authorize,
    credentials: Rc<CredentialStore>,
}

#[async_trait(?Send)]
impl ExecutionResumeAuthority for Renewing {
    fn actor(&self) -> &MutationActor {
        &self.actor
    }
    async fn authorize(&self, _: &ExecutionResumeOrigin) -> Result<()> {
        if let Authorize::Revokes = self.authorize {
            self.credentials
                .revoke(self.actor.credential_id.as_deref().unwrap())
                .await?;
        }
        Ok(())
    }
}

#[track_caller]
fn resume_required<T: std::fmt::Debug>(result: Result<T>) {
    let error = result.unwrap_err();
    assert_eq!(*error.code(), ErrorCode::RunState);
    assert_eq!(error.details().unwrap()["executionResumeRequired"], json!(true));
}

#[test]
fn executes_the_original_accepted_root_with_the_same_principals_current_authority_after_restart() {
    run(async {
        let f = Fixture::new().await;
        assert!(f.boot.credentials.current(&f.first.credential_id).is_err());
        f.reconciled().await;
        f.completed().await;
        assert_eq!(f.boot.status(&f.run_id).await, RunStatus::Completed);
        assert_eq!(f.boot.dispatches.failed.get(), 0);
        assert_eq!(
            f.boot.orchestrator.list_runs().await.unwrap(),
            std::slice::from_ref(&f.run_id)
        );
        assert_eq!(f.boot.ownership.owner(&f.run_id).unwrap().as_deref(), Some("owner"));
        let events = to_value(&f.boot.events(&f.run_id).await);
        assert_eq!(events[0]["payload"]["actor"]["principalId"], json!("owner"));
        assert!(!stringify(&events).contains("orca1."));
        f.close().await;
    });
}

/// A credential of `principal` with these permissions does not recover the run.
fn rejects_recovery(principal: &str, permissions: Option<&[Permission]>) {
    run(async {
        let f = Fixture::new().await;
        let issued = match permissions {
            Some(permissions) => issue_only(&f.boot.credentials, principal, permissions, RunScope::All).await,
            None => crate::security_harness::issue(&f.boot.credentials, principal, PresetName::Owner).await,
        };
        let before = f.boot.events(&f.run_id).await;
        let answer = f.reconcile(&issued.token).await;
        assert_eq!(answer["ok"], json!(false), "{answer}");
        settle().await;
        assert_eq!(f.boot.dispatches.executed.get(), 0);
        assert_eq!(f.boot.events(&f.run_id).await, before);
        f.close().await;
    });
}

#[test]
fn rejects_recovery_with_different_principal() {
    rejects_recovery("someone-else", None);
}

#[test]
fn rejects_recovery_with_missing_launch() {
    rejects_recovery("owner", Some(&[Permission::PlanWrite, Permission::RunsControl]));
}

#[test]
fn rejects_recovery_with_missing_plan_write() {
    rejects_recovery("owner", Some(&[Permission::RunsStart, Permission::RunsControl]));
}

#[test]
fn cannot_renew_without_run_control_and_can_retry_with_a_fully_authorized_credential() {
    run(async {
        let f = Fixture::new().await;
        let permissions = [Permission::RunsStart, Permission::PlanWrite];
        let issued = issue_only(&f.boot.credentials, "owner", &permissions, RunScope::All).await;
        let before = f.boot.events(&f.run_id).await;
        let answer = f.reconcile(&issued.token).await;
        assert_eq!(answer["ok"], json!(false), "{answer}");
        assert_eq!(answer["error"]["code"], json!("AUTH_FORBIDDEN"), "{answer}");
        assert_eq!(f.boot.dispatches.executed.get(), 0);
        assert_eq!(f.boot.dispatches.failed.get(), 0);
        assert_eq!(f.boot.events(&f.run_id).await, before);
        assert_eq!(f.boot.leases().await, 0);
        f.reconciled().await;
        f.completed().await;
        assert_eq!(f.boot.status(&f.run_id).await, RunStatus::Completed);
        assert_eq!(f.boot.dispatches.failed.get(), 0);
        f.close().await;
    });
}

#[test]
fn preflights_recovery_without_installing_reusable_execution_authority() {
    run(async {
        let f = Fixture::new().await;
        let authority = f.owner(Authorize::Allows);
        let checked = f.boot.runtime.check_resume_authority(&f.run_id, Some(authority));
        checked.await.unwrap();
        let executed = Cell::new(false);
        let execute = Box::new(|| {
            executed.set(true);
            Box::pin(f.boot.orchestrator.run(&f.run_id)) as _
        });
        resume_required(f.boot.runtime.with_resume_authority(&f.run_id, None, execute).await);
        assert!(!executed.get());
        assert_eq!(f.boot.leases().await, 0);
        assert_eq!(f.boot.status(&f.run_id).await, RunStatus::Created);
        f.close().await;
    });
}

#[test]
fn rejects_revocation_during_asynchronous_renewal_preparation_without_attaching() {
    run(async {
        let f = Fixture::new().await;
        let before = f.boot.events(&f.run_id).await;
        let authority = f.owner(Authorize::Revokes);
        resume_required(f.boot.runtime.check_resume_authority(&f.run_id, Some(authority)).await);
        assert_eq!(f.boot.events(&f.run_id).await, before);
        assert_eq!(f.boot.leases().await, 0);
        f.close().await;
    });
}

#[test]
fn acknowledges_reconciliation_before_slow_execution_completes_and_waits_for_it_during_teardown() {
    run(async {
        let (held, hold) = Promise::with_resolver();
        let (released, release) = Promise::with_resolver();
        let f = Fixture::holding(Some(Hold {
            held: hold,
            release: released,
        }))
        .await;
        f.reconciled().await;
        held.await;
        assert_eq!(f.boot.status(&f.run_id).await, RunStatus::Running);
        let (directory, dispatches, run_id) = (f.files.path("."), f.boot.dispatches.clone(), f.run_id.clone());
        let finished = Rc::new(Cell::new(false));
        let cleanup = {
            let finished = finished.clone();
            Promise::spawn(async move {
                f.close().await;
                finished.set(true);
            })
        };
        settle().await;
        assert!(!finished.get());
        assert!(directory.is_dir());
        release.resolve(());
        let completed = dispatches.completed(&run_id).await.unwrap();
        assert_eq!(completed.run.status, RunStatus::Completed);
        assert_eq!(completed.run.id, run_id);
        cleanup.await;
        assert!(finished.get());
        assert!(!directory.exists());
        assert_eq!(dispatches.failed.get(), 0);
    });
}
