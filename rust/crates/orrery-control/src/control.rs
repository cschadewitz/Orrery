//! The control model: the methods that write without needing a plan, and the one function the CLI
//! and the daemon both answer a gate through. From packages/daemon/src/control.ts.
//!
//! The lease is the guard, and it is checked first. A run another live process drives is refused at
//! once with that holder's pid and host: `run` would wait for the lease, and a client that waits on
//! an HTTP call cannot tell that from a hang.
//!
//! Every gate parks to the log. The answer is a write to that log and a new drive of the run, so it
//! survives a restart of the daemon.

mod answer;
mod dry_runs;
mod sessions;
mod standing;

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::launch::{LaunchSelection, Launches};
use orrery_auth::method::IdCheck;
use orrery_base::{Clock, ErrorCode, OrreryError, Promise, Result, json};
use orrery_engine::orchestrator::Orchestrator;
use orrery_model::generated::model_run::EffectReviewDecision;
use orrery_model::{FileRestore, MutationActor, RunState, RunStatus, WorkItemStatus};
use orrery_protocol::{
    ClaimOwnerView, ClaimView, ClaimsReleaseParams, ClaimsReleaseResult, ConfigDocument, DisplayStatus, RunSummaryView,
    RunsCancelParams, RunsCancelResult, RunsRestoreFilesParams, RunsRestoreFilesResult, RunsRestoreFilesResultRestore,
    RunsRestoreFilesResultRestoreFiles, RunsResumeParams, RunsResumeResult, RunsReviewEffectParams,
    RunsReviewEffectResult, RunsStartParams, RunsStartResult,
};
use orrery_run::live_input::{Execute, ExecutionActivityReason, ExecutionResumeAuthority};
use orrery_run::orchestrator::{
    CancelGuard, HeldRunLease, OrchestratorControl, RestoreFilesOptions, ReviewOptions, StartRunOptions,
};

use crate::faults::{fault, merged};
use orrery_protocol::errors::ProtocolOnlyErrorCode as Code;

pub use answer::{AnswerAndResume, AnswerAndResumeResult, AnswerCall, ResumeWith, answer_and_resume};
pub use dry_runs::RETRY_AFTER;
pub use orrery_auth::method::{OperatorDecisionKind, OperatorDecisionTarget};
pub use sessions::refused_delivery;

/// What the control model shows its results with. The daemon's read model implements it, so a client
/// folds one status vocabulary.
#[async_trait(?Send)]
pub trait ControlReads {
    /// `runs.get`'s summary of a run.
    async fn run_view(&self, run_id: &str) -> Result<RunSummaryView>;
    /// The claim on a work item as `claims.list` shows it.
    async fn claim_view(&self, work_item_id: &str) -> Result<Option<ClaimView>>;
}

/// Tells clients that a configuration document changed.
#[async_trait(?Send)]
pub trait ConfigAnnouncer {
    async fn announce(&self, document: ConfigDocument) -> Result<()>;
}

pub struct ControlModelOptions {
    pub orchestrator: Rc<dyn OrchestratorControl>,
    pub reads: Rc<dyn ControlReads>,
    /// The configurations a launch is captured from. Without it a run starts on the orchestrator's
    /// own.
    pub generations: Option<Rc<dyn Launches>>,
    /// The permission sidecar an "always" answer appends to. Without it, `always` is refused.
    pub permissions_file: Option<String>,
    /// Where the write of an "always" answer is announced (#266).
    pub config: Option<Rc<dyn ConfigAnnouncer>>,
    /// The orchestrator's own clock when it is left out.
    pub clock: Option<Rc<dyn Clock>>,
}

pub(crate) struct Inner {
    orc: Rc<dyn OrchestratorControl>,
    /// The same orchestrator as the engine's own type, beside which a draft is simulated (#183).
    engine: Option<Rc<Orchestrator>>,
    reads: Rc<dyn ControlReads>,
    generations: Option<Rc<dyn Launches>>,
    permissions_file: Option<String>,
    config: Option<Rc<dyn ConfigAnnouncer>>,
    clock: Rc<dyn Clock>,
    /// The unfinished dry runs this process found when it started (#183): the only runs the sweep may
    /// cancel. It is taken before this process makes a dry run of its own.
    interrupted_dry_runs: RefCell<Option<Promise<Result<Vec<String>>>>>,
}

/// The writing methods that need no plan, over one orchestrator holding one lease per run. Every
/// clone is the same model.
#[derive(Clone)]
pub struct ControlModel(Rc<Inner>);

pub(crate) fn is_finished(state: &RunState) -> bool {
    is_final(state.run.status)
}

pub(crate) fn is_final(status: RunStatus) -> bool {
    matches!(status, RunStatus::Completed | RunStatus::Failed | RunStatus::Cancelled)
}

async fn lease_of(orc: &dyn OrchestratorControl, run_id: &str) -> Result<Option<HeldRunLease>> {
    let leases = orc.list_leases().await?;
    Ok(leases.into_iter().find(|held| held.run_id == run_id))
}

/// Refuse a write to a run some other live process drives, naming that process. A lapsed lease is
/// no refusal, since the next `run` takes it over, and neither is this daemon's own.
async fn refuse_if_leased_elsewhere(orc: &dyn OrchestratorControl, run_id: &str) -> Result<()> {
    let Some(held) = lease_of(orc, run_id).await? else {
        return Ok(());
    };
    let lease = &held.lease;
    if held.lapsed || lease.holder == orc.lease_holder() {
        return Ok(());
    }
    let (pid, host) = (lease.pid, &lease.host);
    Err(fault(
        Code::RunLeasedElsewhere,
        format!(
            "run {run_id} is being interpreted by pid {pid} on {host}: do it there, or take the lease with 'orrery \
             leases break {run_id} --force'"
        ),
        json!({
            "runId": run_id,
            "holder": lease.holder,
            "pid": pid,
            "host": host,
            "renewedAt": lease.renewed_at,
        }),
    ))
}

/// Drive `run_id`, telling a lost lease in the wire's words. Every check of a lease has a race after
/// it: another process can take it before the engine does, or take it away during the run (#267).
async fn leased<T>(run_id: &str, drive: impl Future<Output = Result<T>>) -> Result<T> {
    drive.await.map_err(|error| {
        if !error.is(ErrorCode::RunLeased) {
            return error;
        }
        let details = merged(json!({ "runId": run_id }), error.details());
        fault(Code::RunLeasedElsewhere, error.message(), details)
    })
}

impl Inner {
    fn as_of(&self) -> String {
        self.clock.iso_now()
    }

    async fn run_view(&self, run_id: &str) -> Result<RunSummaryView> {
        self.reads.run_view(run_id).await
    }

    /// `resume`, with the authority to execute that the daemon's live inputs ask for.
    async fn resume(&self, run_id: &str, authority: Option<Rc<dyn ExecutionResumeAuthority>>) -> Result<RunState> {
        match self.orc.live_input() {
            Some(live) => {
                let resume: Execute<'_> = Box::new(|| self.orc.resume(run_id));
                live.with_resume_authority(run_id, authority, resume).await
            }
            None => self.orc.resume(run_id).await,
        }
    }
}

impl ControlModel {
    /// Without an engine to simulate beside: this model refuses a dry run.
    pub fn new(options: ControlModelOptions) -> Self {
        Self::make(options, None)
    }

    /// `engine` is the orchestrator of the options.
    pub fn with_dry_runs(options: ControlModelOptions, engine: Rc<Orchestrator>) -> Self {
        Self::make(options, Some(engine))
    }

    fn make(options: ControlModelOptions, engine: Option<Rc<Orchestrator>>) -> Self {
        let clock = options.clock.unwrap_or_else(|| options.orchestrator.clock().clone());
        ControlModel(Rc::new(Inner {
            orc: options.orchestrator,
            engine,
            reads: options.reads,
            generations: options.generations,
            permissions_file: options.permissions_file,
            config: options.config,
            clock,
            interrupted_dry_runs: RefCell::default(),
        }))
    }

    pub fn execution_orchestrator(&self) -> &Rc<dyn OrchestratorControl> {
        &self.0.orc
    }

    pub fn supports_live_inputs(&self) -> bool {
        self.0.orc.live_input().is_some()
    }

    /// `runs.resume`: drive a parked run here, under this daemon's lease, until it stops again.
    pub async fn resume_run(
        &self,
        params: RunsResumeParams,
        authority: Option<Rc<dyn ExecutionResumeAuthority>>,
    ) -> Result<RunsResumeResult> {
        let own = &self.0;
        let run_id = &params.run_id;
        let state = own.orc.get_state(run_id).await?;
        if is_finished(&state) {
            let status = state.run.status;
            return Err(fault(
                Code::RunNotWaiting,
                format!("run {run_id} is {status}: it has finished"),
                json!({ "runId": run_id, "status": status }),
            ));
        }
        refuse_if_leased_elsewhere(&*own.orc, run_id).await?;
        leased(run_id, own.resume(run_id, authority)).await?;
        Ok(RunsResumeResult {
            run: own.run_view(run_id).await?,
            as_of: own.as_of(),
        })
    }

    /// `runs.cancel`: close the run and everything under it. `cancel` takes the lease itself; the
    /// check here only makes the refusal fast, and gives it the holder's pid.
    pub async fn cancel_run(
        &self,
        params: RunsCancelParams,
        actor: Option<MutationActor>,
        guard: Option<CancelGuard>,
    ) -> Result<RunsCancelResult> {
        let own = &self.0;
        let run_id = &params.run_id;
        refuse_if_leased_elsewhere(&*own.orc, run_id).await?;
        leased(run_id, own.orc.cancel(run_id, params.reason, actor, guard)).await?;
        Ok(RunsCancelResult {
            run: own.run_view(run_id).await?,
            as_of: own.as_of(),
        })
    }

    /// `runs.reviewEffect` (#357): record an operator's review of a step attempt that may have acted
    /// outside Orrery and never finished. It drives nothing.
    pub async fn review_effect(
        &self,
        params: RunsReviewEffectParams,
        actor: Option<MutationActor>,
    ) -> Result<RunsReviewEffectResult> {
        let own = &self.0;
        let run_id = &params.run_id;
        let decision: EffectReviewDecision = params.decision;
        refuse_if_leased_elsewhere(&*own.orc, run_id).await?;
        let options = ReviewOptions {
            actor,
            note: params.note.filter(|note| !note.is_empty()),
        };
        leased(
            run_id,
            own.orc.review_effect(run_id, &params.step_run_id, decision, options),
        )
        .await?;
        Ok(RunsReviewEffectResult {
            run: own.run_view(run_id).await?,
            as_of: own.as_of(),
        })
    }

    /// `runs.restoreFiles` (#1139): put the files Claude's edit tools changed in an interrupted step
    /// back to its file checkpoint, under the run's lease.
    pub async fn restore_files(
        &self,
        params: RunsRestoreFilesParams,
        actor: Option<MutationActor>,
    ) -> Result<RunsRestoreFilesResult> {
        let own = &self.0;
        let run_id = &params.run_id;
        refuse_if_leased_elsewhere(&*own.orc, run_id).await?;
        let options = RestoreFilesOptions {
            actor,
            exclusive: params.exclusive == Some(true),
        };
        let restored = leased(run_id, own.orc.restore_files(run_id, &params.step_run_id, options)).await?;
        Ok(RunsRestoreFilesResult {
            run: own.run_view(run_id).await?,
            as_of: own.as_of(),
            restore: restore_view(restored.restore),
        })
    }

    /// Drive an admitted run here, if nothing has yet, until it parks or finishes.
    pub async fn settle_admitted(&self, run_id: &str) -> Result<RunsStartResult> {
        let own = &self.0;
        let status = own.orc.get_state(run_id).await?.run.status;
        if matches!(status, RunStatus::Created | RunStatus::Running) {
            leased(run_id, own.orc.run(run_id)).await?;
        }
        Ok(RunsStartResult {
            run_id: run_id.to_owned(),
            run: own.run_view(run_id).await?,
            as_of: own.as_of(),
        })
    }

    /// `runs.start`: create a run and drive it here until it parks or finishes. It never creates a
    /// Request; `requests.submit` does that.
    pub async fn start_run(
        &self,
        params: RunsStartParams,
        attribute: Option<IdCheck>,
        actor: Option<MutationActor>,
    ) -> Result<RunsStartResult> {
        let own = &self.0;
        let _dispatch = own.enter_dispatch()?;
        let given = |value: Option<String>| value.filter(|text| !text.is_empty());
        let workflow_version = given(params.workflow_version);
        let expected_workflow_revision = given(params.expected_workflow_revision);
        let expected_config_generation = given(params.expected_config_generation);
        let captured = match &own.generations {
            Some(generations) => {
                let selection = LaunchSelection {
                    workflow_version: workflow_version.clone(),
                    expected_workflow_revision: expected_workflow_revision.clone(),
                    expected_config_generation: expected_config_generation.clone(),
                    ..LaunchSelection::workflow(params.workflow_id.clone())
                };
                Some(generations.capture_launch(selection).await?)
            }
            None => None,
        };
        if expected_config_generation.is_some() && captured.is_none() {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "configuration generations are unavailable",
            ));
        }
        let options = StartRunOptions {
            actor,
            workflow_id: Some(params.workflow_id),
            vars: Some(params.vars.into_iter().collect()),
            workflow_version,
            expected_workflow_revision,
            request_id: given(params.request_id),
            work_item_id: given(params.work_item_id),
            ..StartRunOptions::default()
        };
        let run_id = match captured {
            Some(captured) => captured.start_run(options).await?,
            None => own.orc.start_run(options, None).await?,
        };
        // Who owns the run is on disk before it can start an agent or a child.
        if let Some(attribute) = attribute {
            attribute(&run_id).await?;
        }
        leased(&run_id, own.orc.run(&run_id)).await?;
        Ok(RunsStartResult {
            run: own.run_view(&run_id).await?,
            run_id,
            as_of: own.as_of(),
        })
    }

    /// `claims.release`: take a work item away from the run that claimed it (#88). The note tells
    /// that an item left `in-progress` still counts as running for the plan's scheduler.
    pub async fn release_claim(&self, params: ClaimsReleaseParams) -> Result<ClaimsReleaseResult> {
        let own = &self.0;
        let as_of = own.as_of();
        let item_id = &params.work_item_id;
        // Read before the release: afterwards there is no claim to show.
        let before = own.reads.claim_view(item_id).await?;
        let released = own.orc.release_claim(item_id, params.force).await?.claim;
        let claim = before.unwrap_or_else(|| ClaimView {
            step_run_id: released.step_run_id.clone().filter(|id| !id.is_empty()),
            ..ClaimView::new(
                released.work_item_id.clone(),
                released.branch.clone(),
                released.at.clone(),
                ClaimOwnerView::new(released.run_id.clone(), DisplayStatus::Stale, true, true),
            )
        });
        let item = own.orc.stores().work_items.get(item_id).await?;
        let note = item.filter(|item| item.status == WorkItemStatus::InProgress).map(|item| {
            let run = item.run_id.filter(|id| !id.is_empty());
            let run = run.map(|id| format!(" (run {id})")).unwrap_or_default();
            format!(
                "{item_id} is still in-progress{run}; the plan scheduler treats it as running until that status changes"
            )
        });
        Ok(ClaimsReleaseResult { claim, note, as_of })
    }
}

impl Inner {
    fn enter_dispatch(&self) -> Result<Option<orrery_base::Subscription>> {
        self.orc
            .runtime_activity()
            .map(|activity| activity.enter(ExecutionActivityReason::Dispatch, true))
            .transpose()
    }
}

fn restore_view(restore: FileRestore) -> RunsRestoreFilesResultRestore {
    let files = restore
        .files
        .into_iter()
        .map(|file| RunsRestoreFilesResultRestoreFiles {
            path: file.path,
            status: file.status,
        })
        .collect();
    RunsRestoreFilesResultRestore {
        outcome: restore.outcome,
        files,
        skipped_links: restore.skipped_links,
        not_restored: restore.not_restored.len() as i64,
        reason: restore.reason,
    }
}
