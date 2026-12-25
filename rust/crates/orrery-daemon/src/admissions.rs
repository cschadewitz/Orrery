//! What drives an admitted run in this daemon, and whose authority it executes under: the admission
//! models of `orrery serve`, from packages/cli/src/commands/index.ts.

use std::rc::Rc;
use std::time::Duration;

use orrery_admission::admission_execution::{AdmissionExecutionStatus, read_admission_execution_status};
use orrery_base::{LocalBoxFuture, Logger, Promise, Result, json};
use orrery_control::admission_retry::{AdmissionRetryModel, AdmissionRetryOptions, never_attached};
use orrery_control::continuation_admission::{ContinuationAdmissionModel, ContinuationAdmissionOptions};
use orrery_control::execution_runtime::DaemonExecutionRuntime;
use orrery_control::request_submission::{
    ExecuteRun, RequestSubmissionModel, RequestSubmissionOptions, ResumeAuthority,
};
use orrery_protocol::generated::runs::{
    AdmissionExecutionView, AdmissionExecutionViewReason as Reason, AdmissionExecutionViewState as State,
};
use orrery_run::live_input::LiveExecution as _;
use orrery_run::model::RunState;
use orrery_run::orchestrator::Orchestrator as _;
use orrery_server::ContinuationRecovery;
use orrery_server::callers::AdmissionExecutionSource;
use orrery_store::continuation_admission_store::{ContinuationLocatorStoreOptions, FileContinuationLocatorStore};

use tokio::sync::Notify;
use tokio::time::{MissedTickBehavior, interval};

use crate::bootstrap::App;
use crate::recovery_log::ContinuationRecoveryLog;

/// The models that admit work, for a daemon that drives runs and whose callers sign in.
pub struct AdmissionModels {
    /// `requests.*`.
    pub requests: Option<Rc<RequestSubmissionModel>>,
    /// `runs.admit`, `runs.recover` and the receipts of every admission.
    pub retries: Option<Rc<AdmissionRetryModel>>,
    /// `runs.continue` and `continuations.*`.
    pub continuations: Rc<ContinuationAdmissionModel>,
}

pub fn admission_models(app: &App, live: &Rc<DaemonExecutionRuntime>, store_dir: &str) -> Result<AdmissionModels> {
    Ok(AdmissionModels {
        requests: request_submissions(app, live).map(Rc::new),
        retries: admission_retries(app, live).map(Rc::new),
        continuations: ContinuationAdmissionModel::new(ContinuationAdmissionOptions {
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
        })?,
    })
}

fn request_submissions(app: &App, live: &Rc<DaemonExecutionRuntime>) -> Option<RequestSubmissionModel> {
    let service = app.program.submissions()?.clone();
    let (dispatched, program, driver) = (app.orchestrator.clone(), app.program.clone(), driver(app, live));
    Some(RequestSubmissionModel::new(RequestSubmissionOptions {
        runtime_activity: Some(live.activity().clone()),
        orchestrator: Some(app.orchestrator.clone()),
        retries: Some(service.clone()),
        service,
        should_dispatch: Some(Rc::new(move |run_id| {
            let orchestrator = dispatched.clone();
            Box::pin(async move { never_attached(&*orchestrator, &run_id).await })
        })),
        check_resume_authority: Some(check_resume_authority(live)),
        execute: Rc::new(move |run_id, authority| {
            let (program, state) = (program.clone(), driver(run_id, authority));
            Box::pin(async move { program.settle(&state.await?).await.map(drop) })
        }),
        execution_failed: needs_recovery(app, "Request execution requires recovery"),
    }))
}

fn admission_retries(app: &App, live: &Rc<DaemonExecutionRuntime>) -> Option<AdmissionRetryModel> {
    let driver = driver(app, live);
    Some(AdmissionRetryModel::new(AdmissionRetryOptions {
        runtime_activity: Some(live.activity().clone()),
        claims: app.retries.clone(),
        requests: app.program.submissions()?.clone(),
        direct: app.direct_admissions.clone(),
        checkpoints: Some(app.checkpoint_admissions.clone()),
        orchestrator: app.orchestrator.clone(),
        execute: Rc::new(move |run_id, authority| {
            let state = driver(run_id, authority);
            Box::pin(async move { state.await.map(drop) })
        }),
        check_resume_authority: Some(check_resume_authority(live)),
        execution_failed: needs_recovery(app, "Run admission requires recovery"),
    }))
}

type Driver = Rc<dyn Fn(String, ResumeAuthority) -> LocalBoxFuture<'static, Result<RunState>>>;

/// Drives the run under the caller's authority to resume it, when it brought one.
fn driver(app: &App, live: &Rc<DaemonExecutionRuntime>) -> Driver {
    let (orchestrator, live) = (app.orchestrator.clone(), live.clone());
    Rc::new(move |run_id, authority| {
        let (orchestrator, live) = (orchestrator.clone(), live.clone());
        Box::pin(async move {
            let run = Box::new(|| Box::pin(orchestrator.run(&run_id)) as _);
            live.with_resume_authority(&run_id, authority, run).await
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

fn needs_recovery(app: &App, message: &'static str) -> Rc<dyn Fn(&str)> {
    let logger = app.logger.clone();
    Rc::new(move |run_id| logger.error(message, json!({ "runId": run_id })))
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

/// How often accepted continuations are looked for that nothing runs yet.
const RECOVERY_INTERVAL: Duration = Duration::from_secs(5);

/// Takes up accepted continuations every few seconds, one pass at a time.
pub struct ContinuationTimer {
    stop: Rc<Notify>,
    passes: Promise<()>,
}

impl ContinuationTimer {
    pub fn start(recovery: ContinuationRecovery, logger: Rc<dyn Logger>) -> Self {
        let stop = Rc::new(Notify::new());
        let stopped = stop.clone();
        // One line per change of state, never one per 5 s tick (#1197).
        let log = ContinuationRecoveryLog::new(logger);
        let passes = Promise::spawn(async move {
            let mut ticks = interval(RECOVERY_INTERVAL);
            ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    biased;
                    () = stopped.notified() => return,
                    _ = ticks.tick() => {}
                }
                match recovery.run().await {
                    Ok(()) => log.passed(),
                    Err(error) => log.failed(&error),
                }
            }
        });
        ContinuationTimer { stop, passes }
    }

    /// Begins no other pass, and waits for the one that runs.
    pub async fn stop(self) {
        self.stop.notify_one();
        self.passes.await;
    }
}
