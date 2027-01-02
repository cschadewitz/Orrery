//! What drives an admitted run in this daemon, and whose authority it executes under: the admission
//! models of `orrery serve`, from packages/cli/src/commands/index.ts.

use std::rc::Rc;

use orrery_admission::admission_execution::{AdmissionExecutionStatus, read_admission_execution_status};
use orrery_base::{Result, describe_error, json};
use orrery_control::admission_retry::{AdmissionRetryModel, AdmissionRetryOptions, never_attached};
use orrery_control::continuation_admission::{ContinuationAdmissionModel, ContinuationAdmissionOptions};
use orrery_control::execution_runtime::DaemonExecutionRuntime;
use orrery_control::request_submission::{ExecuteRun, RequestSubmissionModel, RequestSubmissionOptions};
use orrery_protocol::generated::runs::{
    AdmissionExecutionView, AdmissionExecutionViewReason as Reason, AdmissionExecutionViewState as State,
};
use orrery_run::live_input::LiveExecution as _;
use orrery_run::orchestrator::Orchestrator as _;
use orrery_server::callers::AdmissionExecutionSource;
use orrery_store::{ContinuationLocatorStoreOptions, FileContinuationLocatorStore};

use crate::bootstrap::App;

/// `runs.admit`, `runs.recover` and the receipts of every admission, for a daemon that drives runs and
/// whose callers sign in.
pub fn admission_retries(app: &App, live: &Rc<DaemonExecutionRuntime>) -> Option<AdmissionRetryModel> {
    let requests = app.program.submissions()?.clone();
    let logger = app.logger.clone();
    Some(AdmissionRetryModel::new(AdmissionRetryOptions {
        runtime_activity: Some(live.activity().clone()),
        claims: app.retries.clone(),
        requests,
        direct: app.direct_admissions.clone(),
        checkpoints: Some(app.checkpoint_admissions.clone()),
        orchestrator: app.orchestrator.clone(),
        execute: execute(app, live),
        check_resume_authority: Some(check_resume_authority(live)),
        execution_failed: Rc::new(move |run_id, error| {
            logger.error(
                "Run admission requires recovery",
                json!({ "runId": run_id, "error": describe_error(error) }),
            );
        }),
    }))
}

/// `requests.*`, for the same daemons.
pub fn request_submissions(app: &App, live: &Rc<DaemonExecutionRuntime>) -> Option<RequestSubmissionModel> {
    let service = app.program.submissions()?.clone();
    let (engine, logger) = (app.orchestrator.clone(), app.logger.clone());
    Some(RequestSubmissionModel::new(RequestSubmissionOptions {
        runtime_activity: Some(live.activity().clone()),
        orchestrator: Some(app.orchestrator.clone()),
        service: service.clone(),
        retries: Some(service),
        should_dispatch: Some(Rc::new(move |run_id| {
            let engine = engine.clone();
            Box::pin(async move { never_attached(&*engine, &run_id).await })
        })),
        execute: execute_program(app, live),
        check_resume_authority: Some(check_resume_authority(live)),
        execution_failed: Rc::new(move |run_id, error| {
            logger.error(
                "Request execution requires recovery",
                json!({ "runId": run_id, "error": describe_error(error) }),
            );
        }),
    }))
}

/// `continuations.*` and `runs.continue`, for the same daemons.
pub fn continuation_admissions(
    app: &App,
    store_dir: &str,
    live: &Rc<DaemonExecutionRuntime>,
) -> Result<Rc<ContinuationAdmissionModel>> {
    ContinuationAdmissionModel::new(ContinuationAdmissionOptions {
        runtime_activity: Some(live.activity().clone()),
        claims: app.retries.clone(),
        orchestrator: app.orchestrator.clone(),
        locators: Rc::new(FileContinuationLocatorStore::new(ContinuationLocatorStoreOptions {
            store_dir: store_dir.to_owned(),
            execution: app.orchestrator.stores().execution.clone(),
            retries: Rc::new(app.retry_claims.clone()),
            lock_timeout_ms: None,
        })),
        schedule: None,
        execution_runtime: live.clone(),
    })
}

/// Drives the run under the caller's authority to resume it, when it brought one.
fn execute(app: &App, live: &Rc<DaemonExecutionRuntime>) -> ExecuteRun {
    let (orchestrator, live) = (app.orchestrator.clone(), live.clone());
    Rc::new(move |run_id, authority| {
        let (orchestrator, live) = (orchestrator.clone(), live.clone());
        Box::pin(async move {
            let run = Box::new(|| Box::pin(orchestrator.run(&run_id)) as _);
            live.with_resume_authority(&run_id, authority, run).await.map(drop)
        })
    })
}

/// [`execute`], and then what the run came to is its request's state.
fn execute_program(app: &App, live: &Rc<DaemonExecutionRuntime>) -> ExecuteRun {
    let (orchestrator, live, program) = (app.orchestrator.clone(), live.clone(), app.program.clone());
    Rc::new(move |run_id, authority| {
        let (orchestrator, live, program) = (orchestrator.clone(), live.clone(), program.clone());
        Box::pin(async move {
            let run = Box::new(|| Box::pin(orchestrator.run(&run_id)) as _);
            let state = live.with_resume_authority(&run_id, authority, run).await?;
            program.settle(&state).await.map(drop)
        })
    })
}

fn check_resume_authority(live: &Rc<DaemonExecutionRuntime>) -> ExecuteRun {
    let live = live.clone();
    Rc::new(move |run_id, authority| {
        let live = live.clone();
        Box::pin(async move { live.check_resume_authority(&run_id, authority).await })
    })
}

/// How an admitted run is driven, for `runs.get`.
pub fn admission_execution_source(app: &App) -> AdmissionExecutionSource {
    let orchestrator = app.orchestrator.clone();
    Rc::new(move |run_id| {
        let orchestrator = orchestrator.clone();
        Box::pin(async move {
            let uncertain = |reason| AdmissionExecutionView {
                reason: Some(reason),
                ..AdmissionExecutionView::new(State::Uncertain)
            };
            Ok(
                match read_admission_execution_status(orchestrator.stores(), &run_id).await {
                    AdmissionExecutionStatus::Ordinary => None,
                    AdmissionExecutionStatus::Ready(_) => Some(AdmissionExecutionView::new(State::Pending)),
                    AdmissionExecutionStatus::Started(_) => Some(AdmissionExecutionView::new(State::Started)),
                    AdmissionExecutionStatus::Unknown => Some(uncertain(Reason::LegacyEvidence)),
                    AdmissionExecutionStatus::Blocked => Some(uncertain(Reason::EvidenceUnavailable)),
                },
            )
        })
    })
}
