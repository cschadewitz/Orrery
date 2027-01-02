//! From packages/daemon/test/request-submission.test.ts: a Request is answered once it is admitted, and its
//! run is driven behind the answer, with the authority that admitted it.

use std::cell::{Cell, RefCell};
use std::future::pending;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::configuration_generation::ConfigurationGenerations;
use orrery_admission::program::{
    ProgramOptions, ProgramService, ProgramSubmission, RequestSubmissionOptions as ServiceOptions,
    RequestSubmissionService,
};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Permission, RunScope};
use orrery_base::{LocalBoxFuture, OrreryError, Result, Work, json, next_turn, system_clock};
use orrery_control::request_submission::{
    ExecuteRun, PrincipalSubmissionAuthority, RequestSubmissionModel, RequestSubmissionOptions,
};
use orrery_engine::executors::builtin_executors;
use orrery_engine::orchestrator::Orchestrator;
use orrery_js::json::from_value;
use orrery_model::submission::{RunAdmissionVerifier, SubmissionAuthority, SubmissionResult, SubmissionService as _};
use orrery_model::{MutationActor, OrreryEventPayload, OrreryEventType, RequestStatus, SubmissionCommand};
use orrery_plan::{Admission, AdmissionState, AdmissionStore, MemoryAdmissionStore};
use orrery_protocol::REQUESTS_SUBMIT_PARAMS_SCHEMA;
use orrery_run::orchestrator::Orchestrator as _;
use orrery_store::{DocumentStore, Stores, memory_stores};
use orrery_testkit::{local, settle, until};
use pretty_assertions::assert_eq;

use crate::support::{Live, authorizer, code, engine_for, principal};

const PROGRAM: &str = r#"
id: program
name: Program
version: "1"
inputSchema:
  unknown: allow
  fields:
    request: { type: object }
    capturedGeneration: { type: string }
    token: { type: string, sensitive: true }
start: s
nodes:
  s: { type: start }
  e: { type: end }
edges: [{ from: s, to: e }]
"#;

/// May submit anything, until a test says that it fails.
struct Submitter {
    actor: MutationActor,
    revoked: Rc<Cell<bool>>,
    /// The ownership of the next run cannot be written.
    disk_fails: Cell<bool>,
}

#[async_trait(?Send)]
impl SubmissionAuthority for Submitter {
    fn workspace_id(&self) -> &str {
        "workspace-test"
    }
    fn actor(&self) -> &MutationActor {
        &self.actor
    }
    async fn authorize(&self, _: &SubmissionCommand) -> Result<()> {
        if self.revoked.get() {
            return Err(OrreryError::plain("revoked after acceptance"));
        }
        Ok(())
    }
    async fn on_run_admitted(&self, _: &str) -> Result<()> {
        if self.disk_fails.take() {
            return Err(OrreryError::plain("disk failed"));
        }
        Ok(())
    }
    fn verifier(&self) -> Option<&dyn RunAdmissionVerifier> {
        Some(self)
    }
}

#[async_trait(?Send)]
impl RunAdmissionVerifier for Submitter {
    async fn verify_run_admitted(&self, _: &str) -> Result<()> {
        Ok(())
    }
}

struct Fixture {
    orchestrator: Rc<Orchestrator>,
    generations: Rc<ConfigurationGenerations>,
    admissions: Rc<dyn AdmissionStore>,
    service: Rc<RequestSubmissionService>,
    authority: Rc<Submitter>,
}

async fn fixture() -> Fixture {
    fixture_over(Rc::new(MemoryAdmissionStore::default()), Rc::default()).await
}

async fn fixture_over(admissions: Rc<dyn AdmissionStore>, revoked: Rc<Cell<bool>>) -> Fixture {
    let (orchestrator, generations) = engine_for(memory_stores(None), PROGRAM, builtin_executors()).await;
    let service = RequestSubmissionService::new(ServiceOptions {
        stores: orchestrator.stores().clone(),
        clock: system_clock(),
        admissions: admissions.clone(),
        launches: generations.clone(),
        retries: None,
    });
    Fixture {
        orchestrator,
        generations,
        admissions,
        service: Rc::new(service.unwrap()),
        authority: Rc::new(Submitter {
            actor: MutationActor::new("local-test".to_owned()),
            revoked,
            disk_fails: Cell::default(),
        }),
    }
}

impl Fixture {
    fn stores(&self) -> &Stores {
        self.orchestrator.stores()
    }

    async fn kinds(&self, run_id: &str) -> Vec<OrreryEventType> {
        let events = self.stores().events.read(run_id).await.unwrap();
        events.iter().map(|event| event.payload.event_type()).collect()
    }
}

/// What went wrong with each run whose dispatch failed.
type Failed = Rc<RefCell<Vec<String>>>;

/// A model over `service`.
fn model(service: &Rc<RequestSubmissionService>, execute: ExecuteRun) -> (RequestSubmissionModel, Failed) {
    let failed = Failed::default();
    let failures = failed.clone();
    let model = RequestSubmissionModel::new(RequestSubmissionOptions {
        runtime_activity: None,
        orchestrator: None,
        service: service.clone(),
        retries: None,
        execute,
        check_resume_authority: None,
        execution_failed: Rc::new(move |_, error| failures.borrow_mut().push(error.message().to_owned())),
        should_dispatch: None,
    });
    (model, failed)
}

/// Each run that was to be driven, and whether an authority came with it.
type Executed = Rc<RefCell<Vec<(String, bool)>>>;

/// Notes what it is asked to drive, then does `work`.
fn noting(work: fn() -> LocalBoxFuture<'static, Result<()>>) -> (ExecuteRun, Executed) {
    let executed = Executed::default();
    let notes = executed.clone();
    let execute: ExecuteRun = Rc::new(move |run_id, authority| {
        notes.borrow_mut().push((run_id, authority.is_some()));
        work()
    });
    (execute, executed)
}

fn command() -> SubmissionCommand {
    SubmissionCommand::new("Build it".to_owned(), "Task".to_owned())
}

/// The admission, the Request and the run of what was accepted.
#[track_caller]
fn accepted(result: &SubmissionResult) -> (&str, &str, &str) {
    match result {
        SubmissionResult::Accepted {
            admission_id,
            request_id,
            run_id,
        } => (admission_id, request_id, run_id),
        other => panic!("not accepted: {other:?}"),
    }
}

#[test]
fn returns_admission_while_execution_is_still_pending_and_never_starts_failed_admissions() {
    local(async {
        let f = fixture().await;
        let (execute, executed) = noting(|| Box::pin(pending()));
        let (model, _) = model(&f.service, execute);
        let result = model.submit(command(), f.authority.clone(), None).await.unwrap();
        let (admission_id, _, run_id) = accepted(&result);
        assert_eq!(*executed.borrow(), []);
        next_turn().await;
        assert_eq!(*executed.borrow(), [(run_id.to_owned(), false)]);
        assert_eq!(model.inspect(admission_id, f.authority.clone()).await.unwrap(), result);
        f.authority.disk_fails.set(true);
        let failed = model.submit(command(), f.authority.clone(), None).await.unwrap();
        assert!(
            matches!(failed, SubmissionResult::RecoverableFailure { .. }),
            "{failed:?}"
        );
        settle().await;
        assert_eq!(executed.borrow().len(), 1);
    });
}

#[test]
fn the_daemon_and_the_program_service_preserve_the_same_links_actor_and_lifecycle() {
    local(async {
        let f = fixture().await;
        let program = ProgramService::new(
            f.orchestrator.clone(),
            ProgramOptions {
                submission: Some(ProgramSubmission {
                    admissions: f.admissions.clone(),
                    launches: f.generations.clone(),
                    retries: None,
                    authority: Some(f.authority.clone()),
                }),
                ..ProgramOptions::default()
            },
        );
        let program = program.unwrap();
        let (engine, settles) = (f.orchestrator.clone(), program.clone());
        let execute: ExecuteRun = Rc::new(move |run_id, _| {
            let (engine, settles) = (engine.clone(), settles.clone());
            Box::pin(async move { settles.settle(&engine.run(&run_id).await?).await.map(drop) })
        });
        let (model, _) = model(program.submissions().unwrap(), execute);
        let daemon = model.submit(command(), f.authority.clone(), None).await.unwrap();
        let (_, daemon_request, daemon_run) = accepted(&daemon);
        let cli = program.submit_and_run(command()).await.unwrap();
        let requests = &f.stores().requests;
        for _ in 0..100 {
            if requests.get(daemon_request).await.unwrap().unwrap().status == RequestStatus::Completed {
                break;
            }
            settle().await;
        }
        let cli_run = &cli.state.run.id;
        assert_eq!(f.kinds(daemon_run).await, f.kinds(cli_run).await);
        for (request_id, run_id) in [(daemon_request, daemon_run), (&cli.request.id, cli_run)] {
            let request = requests.get(request_id).await.unwrap().unwrap();
            assert_eq!((&*request.title, &*request.body), ("Build it", "Task"));
            assert_eq!(request.status, RequestStatus::Completed);
            assert_eq!(request.program_run_id.as_deref(), Some(run_id));
            let events = f.stores().events.read(run_id).await.unwrap();
            let OrreryEventPayload::RunCreated(created) = &events[0].payload else {
                panic!("a run starts with run.created: {:?}", events[0])
            };
            assert_eq!(created.request_id.as_deref(), Some(request_id));
            let actor = created.actor.as_ref().map(|actor| &*actor.principal_id);
            assert_eq!(actor, Some("local-test"));
        }
    });
}

#[test]
fn uses_live_verified_permissions_and_exact_ownership_and_a_callers_source_is_never_identity() {
    local(async {
        let f = fixture().await;
        let owner = Live::new(principal("owner", Permission::ALL));
        owner.change(|own| own.scope.runs = RunScope::All);
        let ownership = OwnershipStore::in_memory();
        let authority = Rc::new(PrincipalSubmissionAuthority {
            workspace_id: "workspace-test".to_owned(),
            principal: owner.read(),
            authorizer: authorizer(ownership.clone()),
            actor: MutationActor::new("owner".to_owned()),
        });
        owner.permit(&[Permission::RunsStart]);
        let refused = f.service.submit(command(), authority.clone(), None).await;
        assert_eq!(code(refused), "AUTH_FORBIDDEN");
        assert!(f.stores().requests.list().await.unwrap().is_empty());
        owner.permit(Permission::ALL);
        let sourced = SubmissionCommand {
            source: Some(from_value(json!({ "kind": "api", "clientId": "attacker" })).unwrap()),
            ..command()
        };
        let result = f.service.submit(sourced, authority.clone(), None).await.unwrap();
        let (admission_id, _, run_id) = accepted(&result);
        assert_eq!(ownership.owner(run_id).unwrap().as_deref(), Some("owner"));
        owner.permit(&[]);
        let reconciled = f.service.reconcile(admission_id, authority.clone()).await;
        assert_eq!(code(reconciled), "AUTH_FORBIDDEN");
        assert_eq!(code(f.service.inspect(admission_id, authority).await), "AUTH_FORBIDDEN");
        let mut params = json!({ "title": "Build it", "body": "Task" });
        assert!(REQUESTS_SUBMIT_PARAMS_SCHEMA.accepts(&params));
        params["principalId"] = json!("owner");
        assert!(!REQUESTS_SUBMIT_PARAMS_SCHEMA.accepts(&params));
    });
}

/// Admissions in memory. Once one is written as accepted, its submitter's authority is revoked.
struct Revoking {
    own: MemoryAdmissionStore,
    records: Rc<dyn DocumentStore<Admission>>,
}

struct RevokingRecords {
    own: Rc<dyn DocumentStore<Admission>>,
    revoked: Rc<Cell<bool>>,
}

impl Revoking {
    fn new(revoked: Rc<Cell<bool>>) -> Self {
        let own = MemoryAdmissionStore::default();
        let records = RevokingRecords {
            own: own.records().clone(),
            revoked,
        };
        Revoking {
            own,
            records: Rc::new(records),
        }
    }
}

#[async_trait(?Send)]
impl AdmissionStore for Revoking {
    fn records(&self) -> &Rc<dyn DocumentStore<Admission>> {
        &self.records
    }
    async fn lock(&self, id: &str, action: Work<'_>) -> Result<()> {
        self.own.lock(id, action).await
    }
}

#[async_trait(?Send)]
impl DocumentStore<Admission> for RevokingRecords {
    async fn put(&self, record: Admission) -> Result<()> {
        let accepted = record.state == AdmissionState::Accepted;
        self.own.put(record).await?;
        if accepted {
            self.revoked.set(true);
        }
        Ok(())
    }
    async fn put_many(&self, records: Vec<Admission>) -> Result<()> {
        self.own.put_many(records).await
    }
    async fn delete(&self, id: &str) -> Result<()> {
        self.own.delete(id).await
    }
    async fn get(&self, id: &str) -> Result<Option<Admission>> {
        self.own.get(id).await
    }
    async fn list(&self) -> Result<Vec<Admission>> {
        self.own.list().await
    }
}

#[test]
fn the_daemon_worker_also_refuses_authority_revoked_during_acceptance() {
    local(async {
        let revoked = Rc::new(Cell::new(false));
        let f = fixture_over(Rc::new(Revoking::new(revoked.clone())), revoked).await;
        let (execute, executed) = noting(|| Box::pin(async { Ok(()) }));
        let (model, failed) = model(&f.service, execute);
        let result = model.submit(command(), f.authority.clone(), None).await.unwrap();
        accepted(&result);
        until(|| !failed.borrow().is_empty()).await;
        assert_eq!(*failed.borrow(), ["revoked after acceptance"]);
        assert_eq!(*executed.borrow(), []);
    });
}
