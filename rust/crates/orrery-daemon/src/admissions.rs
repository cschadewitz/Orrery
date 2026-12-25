//! What drives an admitted run in this daemon, and whose authority it executes under: the admission
//! models of `orrery serve`, from packages/cli/src/commands/index.ts.

use std::rc::Rc;

use orrery_admission::admission_execution::{AdmissionExecutionStatus, read_admission_execution_status};
use orrery_base::json;
use orrery_control::admission_retry::{AdmissionRetryModel, AdmissionRetryOptions};
use orrery_control::execution_runtime::DaemonExecutionRuntime;
use orrery_control::request_submission::ExecuteRun;
use orrery_protocol::{AdmissionExecutionView, AdmissionExecutionViewReason, AdmissionExecutionViewState};
use orrery_run::live_input::LiveExecution as _;
use orrery_run::orchestrator::Orchestrator as _;
use orrery_server::callers::AdmissionExecutionSource;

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
        execution_failed: Rc::new(move |run_id| {
            logger.error("Run admission requires recovery", json!({ "runId": run_id }));
        }),
    }))
}

/// How far a run that was admitted has come, as its evidence says (`runs.get`).
pub fn admission_execution(app: &App) -> AdmissionExecutionSource {
    let stores = app.orchestrator.stores().clone();
    Rc::new(move |run_id| {
        let stores = stores.clone();
        Box::pin(async move {
            let uncertain = |reason| AdmissionExecutionView {
                reason: Some(reason),
                ..AdmissionExecutionView::new(AdmissionExecutionViewState::Uncertain)
            };
            Ok(match read_admission_execution_status(&stores, &run_id).await {
                AdmissionExecutionStatus::Ordinary => None,
                AdmissionExecutionStatus::Ready(_) => {
                    Some(AdmissionExecutionView::new(AdmissionExecutionViewState::Pending))
                }
                AdmissionExecutionStatus::Started(_) => {
                    Some(AdmissionExecutionView::new(AdmissionExecutionViewState::Started))
                }
                AdmissionExecutionStatus::Unknown => Some(uncertain(AdmissionExecutionViewReason::LegacyEvidence)),
                AdmissionExecutionStatus::Blocked => Some(uncertain(AdmissionExecutionViewReason::EvidenceUnavailable)),
            })
        })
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

fn check_resume_authority(live: &Rc<DaemonExecutionRuntime>) -> ExecuteRun {
    let live = live.clone();
    Rc::new(move |run_id, authority| {
        let live = live.clone();
        Box::pin(async move { live.check_resume_authority(&run_id, authority).await })
    })
}
