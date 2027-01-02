//! From packages/daemon/test/operator-mutation-receipts.test.ts: what the keyed admissions answer, for a
//! Request and for a run alike. The Requests go through the submission service of these suites.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_admission::direct_admission::DirectAdmissionService;
use orrery_auth::errors::auth_forbidden;
use orrery_base::{Json, OrreryError, Result, json};
use orrery_control::admission_retry::{AdmissionRetryModel, AdmissionRetryOptions, never_attached};
use orrery_control::request_submission::{ExecuteRun, RequestSubmissionModel, RequestSubmissionOptions};
use orrery_js::json::{from_value, to_value};
use orrery_model::admission_retry::{RetryOptions, RetryResult};
use orrery_model::submission::*;
use orrery_model::{RunStatus, SubmissionCommand};
use orrery_run::orchestrator::{Orchestrator, OrchestratorControl};
use orrery_store::{FileExecutionStore, LeaseRequest, memory_stores};
use orrery_testkit::{TempWorkspace, assert_includes, local, settle, until};
use pretty_assertions::assert_eq;

use crate::support::launches::{Admitter, Launcher, claims, generate};
use crate::support::runs::{Runs, options, workflow};
use crate::support::seam::Latch;
use crate::support::stores::Watched;
use crate::support::submissions::Submissions;
use crate::support::{code, refusal};

const PROGRAM: &str = "
id: program
name: Program
version: '1'
inputSchema:
  unknown: allow
  fields:
    request: { type: object }
start: s
nodes:
  s: { type: start }
  e: { type: end }
edges: [{ from: s, to: e }]
";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Request,
    Direct,
}

const KINDS: [Kind; 2] = [Kind::Request, Kind::Direct];

struct Fixture {
    kind: Kind,
    stores: Watched,
    runs: Rc<Runs>,
    authority: Rc<Admitter>,
    launcher: Rc<Launcher>,
    submissions: Rc<Submissions>,
    direct: Rc<DirectAdmissionService>,
    request_model: RequestSubmissionModel,
    direct_model: AdmissionRetryModel,
    executed: Rc<RefCell<Vec<String>>>,
    completed: Rc<Cell<usize>>,
    failed: Rc<Cell<usize>>,
    _dir: TempWorkspace,
}

async fn fixture(kind: Kind) -> Fixture {
    let stores = Watched::over(memory_stores(None));
    let runs = Runs::new(options(stores.stores.clone(), [workflow(PROGRAM)]));
    let config = json!({ "agents": [], "program": { "workflow": "program", "itemWorkflow": "program" } });
    let launcher = Launcher::over(generate(&runs, config).await);
    let dir = TempWorkspace::new();
    let sealed = Rc::new(FileExecutionStore::new(&dir.path().to_string_lossy()));
    let claims = claims(&dir, sealed);
    let submissions = Submissions::new(runs.stores(), launcher.clone(), claims.clone());
    let direct = DirectAdmissionService::new(runs.stores().clone(), claims.clone(), launcher.clone());
    let direct = Rc::new(direct.unwrap());
    let executed: Rc<RefCell<Vec<String>>> = Rc::default();
    let (completed, failed) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
    let (driver, seen, done) = (runs.clone(), executed.clone(), completed.clone());
    let execute: ExecuteRun = Rc::new(move |run_id, _| {
        let (driver, done) = (driver.clone(), done.clone());
        seen.borrow_mut().push(run_id.clone());
        Box::pin(async move {
            driver.run(&run_id).await?;
            done.set(done.get() + 1);
            Ok(())
        })
    });
    let failures = failed.clone();
    let execution_failed: Rc<dyn Fn(&str, &OrreryError)> = Rc::new(move |_, _| failures.set(failures.get() + 1));
    let unattached = runs.clone();
    let request_model = RequestSubmissionModel::new(RequestSubmissionOptions {
        runtime_activity: None,
        orchestrator: None,
        service: submissions.clone(),
        retries: Some(submissions.clone()),
        execute: execute.clone(),
        check_resume_authority: None,
        execution_failed: execution_failed.clone(),
        should_dispatch: Some(Rc::new(move |run_id| {
            let runs = unattached.clone();
            Box::pin(async move { never_attached(&*runs, &run_id).await })
        })),
    });
    let direct_model = AdmissionRetryModel::new(AdmissionRetryOptions {
        runtime_activity: None,
        claims,
        requests: submissions.clone(),
        direct: direct.clone(),
        checkpoints: None,
        orchestrator: runs.clone(),
        execute,
        check_resume_authority: None,
        execution_failed,
    });
    let authority = Admitter::new(runs.stores());
    runs.engine.admission_execution.set(Some(authority.clone()));
    Fixture {
        kind,
        authority,
        stores,
        runs,
        launcher,
        submissions,
        direct,
        request_model,
        direct_model,
        executed,
        completed,
        failed,
        _dir: dir,
    }
}

fn retry() -> RetryOptions {
    RetryOptions::keyed("operator-intent")
}

fn request_command() -> SubmissionCommand {
    SubmissionCommand {
        workflow_id: Some("program".to_owned()),
        ..SubmissionCommand::new("Operator Request".to_owned(), "Task".to_owned())
    }
}

fn direct_command() -> DirectAdmissionCommand {
    DirectAdmissionCommand {
        workflow_id: "program".to_owned(),
        ..DirectAdmissionCommand::default()
    }
}

impl Fixture {
    async fn submit(&self) -> Result<RetryResult<Json>> {
        let authority = self.authority.clone();
        match self.kind {
            Kind::Request => {
                let submitted = self.request_model.submit_retry(request_command(), authority, retry());
                submitted.await?.try_map(|result| Ok(to_value(&result)))
            }
            Kind::Direct => {
                let command = direct_command();
                let admitted = self.direct_model.admit_retry(&command, retry(), authority);
                admitted.await?.try_map(|result| Ok(to_value(&result)))
            }
        }
    }

    /// The service itself, which dispatches nothing.
    async fn seed(&self) -> RetryResult<Json> {
        use orrery_control::request_submission::RetrySubmissions as _;
        let authority = self.authority.clone();
        let answer = match self.kind {
            Kind::Request => {
                let submitted = self.submissions.submit_retry(request_command(), retry(), authority);
                submitted.await.unwrap().try_map(|result| Ok(to_value(&result)))
            }
            Kind::Direct => {
                let command = direct_command();
                let admitted = self.direct.admit_run(&command, retry(), authority);
                admitted.await.unwrap().try_map(|result| Ok(to_value(&result)))
            }
        };
        answer.unwrap()
    }

    async fn legacy(&self) -> Result<Json> {
        let authority = self.authority.clone();
        match self.kind {
            Kind::Request => {
                let submitted = self.request_model.submit(request_command(), authority, Some(retry()));
                Ok(to_value(&submitted.await?))
            }
            Kind::Direct => {
                let command = direct_command();
                Ok(to_value(&self.direct_model.admit(&command, retry(), authority).await?))
            }
        }
    }

    /// The older method's result: a run's has the id of its operation.
    fn legacy_of(&self, first: &RetryResult<Json>) -> Json {
        let mut result = first.result().unwrap().clone();
        if self.kind == Kind::Direct {
            result["operationId"] = json!(first.operation_id());
        }
        result
    }

    /// The authority ends: every later check refuses.
    fn revoke(&self) {
        self.authority.authorize.always(|_, _| async { Err(auth_forbidden()) });
    }

    async fn requests(&self) -> usize {
        self.stores.stores.requests.list().await.unwrap().len()
    }
}

fn replay_of(first: &RetryResult<Json>) -> RetryResult<Json> {
    RetryResult::Resolved {
        operation_id: first.operation_id().to_owned(),
        replayed: true,
        result: first.result().unwrap().clone(),
    }
}

fn run_of(first: &RetryResult<Json>) -> String {
    first.result().unwrap()["runId"].as_str().unwrap().to_owned()
}

#[test]
fn returns_real_accepted_and_replayed_envelopes_and_preserves_legacy_results_without_executing_an_attached_run_twice() {
    for kind in KINDS {
        local(async {
            let f = fixture(kind).await;
            let first = f.submit().await.unwrap();
            let accepted = json!({ "state": "resolved", "replayed": false, "result": { "state": "accepted" } });
            assert_includes(&first, accepted);
            assert_eq!(
                first.result().unwrap().get("requestId").is_some(),
                kind == Kind::Request
            );
            assert!(f.executed.borrow().is_empty());
            until(|| f.completed.get() == 1).await;
            let run_id = run_of(&first);
            let events = f.runs.log(&run_id).await;
            assert_eq!(f.submit().await.unwrap(), replay_of(&first));
            assert_eq!(f.legacy().await.unwrap(), f.legacy_of(&first));
            settle().await;
            assert_eq!(*f.executed.borrow(), std::slice::from_ref(&run_id));
            assert_eq!(f.failed.get(), 0);
            assert_eq!(f.runs.log(&run_id).await, events);
            assert_eq!(f.runs.list_runs().await.unwrap(), [run_id]);
            assert_eq!(f.requests().await, usize::from(kind == Kind::Request));
        });
    }
}

#[test]
fn preserves_a_live_writers_in_progress_receipt_while_the_legacy_method_still_fails_with_run_state() {
    for kind in KINDS {
        local(async {
            let f = Rc::new(fixture(kind).await);
            let (entered, held) = (Latch::new(), Latch::new());
            let (starting, holding) = (entered.clone(), held.clone());
            f.launcher.before_start.always(move |(), start| {
                let (starting, holding) = (starting.clone(), holding.clone());
                async move {
                    starting.release();
                    holding.wait().await;
                    start.await
                }
            });
            let writer = f.clone();
            let first = orrery_base::Promise::spawn(async move { writer.submit().await });
            entered.wait().await;
            let pending = f.submit().await.unwrap();
            let RetryResult::InProgress { operation_id, .. } = &pending else {
                panic!("{pending:?}")
            };
            assert!(!operation_id.is_empty());
            let shown = json!({ "state": "in-progress", "operationId": operation_id, "recovery": "inspect-or-retry" });
            assert_eq!(to_value(&pending), shown);
            let refused = refusal(f.legacy().await);
            assert_eq!(refused.code, "RUN_STATE");
            assert_eq!(to_value(&refused.details), shown);
            assert!(f.executed.borrow().is_empty());
            held.release();
            first.await.unwrap();
            until(|| f.completed.get() == 1).await;
            assert_eq!(f.runs.list_runs().await.unwrap().len(), 1);
        });
    }
}

#[test]
fn preserves_real_recoverable_failures_and_their_replay_without_dispatch() {
    for kind in KINDS {
        local(async {
            let f = fixture(kind).await;
            let interrupted = |_, _| async { Err(OrreryError::plain("ownership write interrupted")) };
            f.authority.on_run_admitted.always(interrupted);
            let first = f.submit().await.unwrap();
            let failed =
                json!({ "state": "resolved", "replayed": false, "result": { "state": "recoverable-failure" } });
            assert_includes(&first, failed);
            assert_eq!(f.submit().await.unwrap(), replay_of(&first));
            assert_eq!(f.legacy().await.unwrap(), f.legacy_of(&first));
            settle().await;
            assert!(f.executed.borrow().is_empty());
            assert_eq!(f.failed.get(), 0);
        });
    }
}

#[test]
fn propagates_current_authority_refusals_unchanged_before_admission() {
    for kind in KINDS {
        local(async {
            let f = fixture(kind).await;
            f.revoke();
            let refused = refusal(f.submit().await);
            let forbidden = json!({ "code": "AUTH_FORBIDDEN", "message": "not permitted" });
            assert_eq!(to_value(&refused), forbidden);
            assert!(f.runs.list_runs().await.unwrap().is_empty());
            assert_eq!(f.requests().await, 0);
            assert!(f.executed.borrow().is_empty());
        });
    }
}

#[test]
fn rechecks_authority_on_the_existing_dispatch_path_after_returning_acceptance() {
    for kind in KINDS {
        local(async {
            let f = fixture(kind).await;
            let accepted = json!({ "state": "resolved", "result": { "state": "accepted" } });
            assert_includes(&f.submit().await.unwrap(), accepted);
            f.revoke();
            until(|| f.failed.get() == 1).await;
            assert!(f.executed.borrow().is_empty());
            assert_eq!(code(f.submit().await), "AUTH_FORBIDDEN");
            assert_eq!(f.runs.list_runs().await.unwrap().len(), 1);
        });
    }
}

#[test]
fn preserves_an_accepted_replay_while_refusing_dispatch_to_a_leased_never_attached_run() {
    for kind in KINDS {
        local(async {
            let f = fixture(kind).await;
            let first = f.seed().await;
            let run_id = run_of(&first);
            let resource = format!("run:{run_id}");
            let request = LeaseRequest {
                resource: resource.clone(),
                holder: "other-worker".to_owned(),
                ..LeaseRequest::default()
            };
            f.stores.stores.leases.acquire(request).await.unwrap();
            assert_eq!(f.submit().await.unwrap(), replay_of(&first));
            until(|| f.stores.leases.get.calls().contains(&resource)).await;
            settle().await;
            assert!(f.executed.borrow().is_empty());
            assert_eq!(f.failed.get(), 0);
            let state = f.runs.get_state(&run_id).await.unwrap();
            assert_eq!(state.run.status, RunStatus::Created);
        });
    }
}

#[test]
fn keeps_legacy_request_services_constructible_and_truthfully_refuses_unavailable_retry_support() {
    local(async {
        let f = fixture(Kind::Request).await;
        let executed = Rc::new(Cell::new(0));
        let seen = executed.clone();
        let model = RequestSubmissionModel::new(RequestSubmissionOptions {
            runtime_activity: None,
            orchestrator: None,
            service: f.submissions.clone(),
            retries: None,
            execute: Rc::new(move |_, _| {
                seen.set(seen.get() + 1);
                Box::pin(async { Ok(()) })
            }),
            check_resume_authority: None,
            execution_failed: Rc::new(|_, _| {}),
            should_dispatch: None,
        });
        assert!(!model.can_submit_retry());
        let command: SubmissionCommand = from_value(json!({ "title": "Old service", "body": "Task" })).unwrap();
        let authority = f.authority.clone();
        let refused = model
            .submit_retry(command.clone(), authority.clone(), RetryOptions::keyed("intent"))
            .await;
        assert_eq!(code(refused), "NOT_SUPPORTED");
        assert!(f.runs.list_runs().await.unwrap().is_empty());
        let submitted = model.submit(command, authority, None).await.unwrap();
        assert_includes(&submitted, json!({ "state": "accepted" }));
        until(|| executed.get() == 1).await;
        assert!(f.request_model.can_submit_retry());
    });
}
