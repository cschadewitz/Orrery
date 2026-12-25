//! The proof that this very process is idle, which an updater asks for before it replaces it: what
//! `startDaemon` of packages/daemon/src/server.ts gives maintenance and binds the runtime's activity to.

use std::rc::{Rc, Weak};

use orrery_auth::DaemonAuthOptions;
use orrery_base::{LocalBoxFuture, OrreryError, Result};
use orrery_control::execution_runtime::DaemonExecutionRuntime;
use orrery_control::maintenance::{RuntimeProof, UnfinishedWork};
use orrery_control::runtime_activity::ActivitySnapshot;
use orrery_engine::orchestrator::Orchestrator;
use orrery_js::json::{from_value, to_value};
use orrery_model::RunStatus;
use orrery_protocol::generated::maintenance::{RUNTIME_MAINTENANCE_TARGET_SCHEMA, RuntimeDrainResultUnfinished};
use orrery_protocol::{HelloResultIdentity, RuntimeActivityReason, RuntimeMaintenanceTarget};
use orrery_run::live_input::{ExecutionActivity as _, LiveExecution as _};
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _};

use crate::methods::MethodSources;

/// More runs than this are not counted: the answer then says that it is incomplete.
const COUNTED_RUNS: usize = 4096;

/// What drives runs in this process, and under whose authority.
#[derive(Clone)]
pub struct RuntimeIdle {
    pub runtime: Rc<DaemonExecutionRuntime>,
    pub orchestrator: Rc<Orchestrator>,
}

impl RuntimeIdle {
    /// What maintenance needs, where callers sign in and the process can be named.
    pub(super) fn proof(&self, identity: &HelloResultIdentity) -> Option<RuntimeProof> {
        let target = RuntimeMaintenanceTarget {
            workspace_id: identity.workspace_id.clone(),
            instance_id: identity.instance_id.clone(),
            process_id: std::process::id().into(),
        };
        RUNTIME_MAINTENANCE_TARGET_SCHEMA.parse(&to_value(&target)).ok()?;
        let orchestrator = Rc::downgrade(&self.orchestrator);
        Some(RuntimeProof {
            activity: self.runtime.activity().clone(),
            target,
            unfinished: Some(Rc::new(move || {
                let orchestrator = orchestrator.upgrade();
                Box::pin(async move {
                    match orchestrator {
                        Some(orchestrator) => unfinished(&orchestrator).await,
                        None => Ok(incomplete()),
                    }
                }) as LocalBoxFuture<'static, _>
            })),
        })
    }

    /// Ties the activity to what is running here, and to the maintenance that closes admission.
    pub(super) fn bind(&self, auth: &DaemonAuthOptions, sources: &Rc<MethodSources>) -> Result<()> {
        // Each of these holds the activity, and so does maintenance.
        let bound = Bound {
            runtime: Rc::downgrade(&self.runtime),
            orchestrator: Rc::downgrade(&self.orchestrator),
            sources: Rc::downgrade(sources),
            auth: auth.clone(),
        };
        let maintained = Rc::downgrade(sources);
        let closed = move || maintained.upgrade()?.maintenance.as_ref()?.existing_work_closed().ok();
        self.runtime.activity().bind(
            move || Ok(bound.snapshot()),
            // What cannot be read lets nothing in.
            move || closed().unwrap_or(true),
        )
    }
}

fn incomplete() -> UnfinishedWork {
    UnfinishedWork {
        unfinished: Vec::new(),
        truncated: true,
    }
}

async fn unfinished(orchestrator: &Orchestrator) -> Result<UnfinishedWork> {
    let ids = orchestrator.list_runs().await?;
    // An oversized or failed inventory cannot establish quiescence.
    if ids.len() > COUNTED_RUNS {
        return Ok(incomplete());
    }
    let mut unfinished: Vec<RuntimeDrainResultUnfinished> = Vec::new();
    for run_id in ids {
        let status = orchestrator.get_summary(&run_id).await?.status;
        if matches!(status, RunStatus::Completed | RunStatus::Failed | RunStatus::Cancelled) {
            continue;
        }
        let status = from_value(to_value(&status)).map_err(OrreryError::foreign)?;
        match unfinished.iter_mut().find(|entry| entry.status == status) {
            Some(group) => group.count += 1,
            None => unfinished.push(RuntimeDrainResultUnfinished { status, count: 1 }),
        }
    }
    Ok(UnfinishedWork {
        unfinished,
        truncated: false,
    })
}

struct Bound {
    runtime: Weak<DaemonExecutionRuntime>,
    orchestrator: Weak<Orchestrator>,
    sources: Weak<MethodSources>,
    auth: DaemonAuthOptions,
}

impl Bound {
    fn snapshot(&self) -> ActivitySnapshot {
        let live = (
            self.runtime.upgrade(),
            self.orchestrator.upgrade(),
            self.sources.upgrade(),
        );
        let (Some(runtime), Some(orchestrator), Some(sources)) = live else {
            return ActivitySnapshot {
                available: false,
                active: Vec::new(),
            };
        };
        let continuations = sources.continuation_admissions.as_ref();
        let active = [
            (
                orchestrator.attached_execution_count() > 0,
                RuntimeActivityReason::Execution,
            ),
            (runtime.port().pending_count() > 0, RuntimeActivityReason::Callback),
            (
                runtime.origin_count() > 0 || orchestrator.lease_activity_count() > 0,
                RuntimeActivityReason::Renewal,
            ),
            (
                continuations.is_some_and(|continuations| continuations.task_count() > 0),
                RuntimeActivityReason::Continuation,
            ),
        ];
        ActivitySnapshot {
            available: self.available(&runtime, &orchestrator, &sources),
            active: active
                .into_iter()
                .filter_map(|(on, reason)| on.then_some(reason))
                .collect(),
        }
    }

    /// Whether everything that can start work here is counted by this activity. The events that callers
    /// are told come from the engine, which the types do not say; the daemon has one engine for both.
    fn available(
        &self,
        runtime: &Rc<DaemonExecutionRuntime>,
        orchestrator: &Rc<Orchestrator>,
        sources: &MethodSources,
    ) -> bool {
        let (Some(identity), Some(token)) = (&sources.identity, self.auth.token()) else {
            return false;
        };
        let (Some(requests), Some(admissions), Some(continuations), Some(control), Some(_)) = (
            &sources.request_submissions,
            &sources.admission_retries,
            &sources.continuation_admissions,
            &sources.control,
            &sources.source,
        ) else {
            return false;
        };
        let activity = runtime.activity();
        let counted = [
            requests.runtime_activity(),
            admissions.runtime_activity(),
            continuations.runtime_activity(),
        ];
        let drives = |driven: *const ()| driven == address(orchestrator);
        let driven = [
            runtime.orchestrator().map(|driven| address(&driven)),
            requests.execution_orchestrator().map(address),
            Some(address(admissions.execution_orchestrator())),
            Some(address(continuations.execution_orchestrator())),
            Some(address(control.execution_orchestrator())),
        ];
        runtime.available()
            && runtime.workspace_id() == Some(&identity.workspace_id)
            && runtime.port().instance_id() == identity.instance_id
            && runtime.matches_authentication(&token.credentials, &token.ownership)
            && driven.into_iter().all(|driven| driven.is_some_and(drives))
            && counted
                .into_iter()
                .all(|counted| counted.is_some_and(|counted| counted.identity() == activity.identity()))
            && address(continuations.execution_runtime()) == address(runtime)
            && sources
                .live_inputs
                .as_ref()
                .is_some_and(|live| address(live) == address(runtime.port()))
            && orchestrator
                .live_input
                .get()
                .is_some_and(|live| address(&live) == address(runtime))
            && orchestrator
                .runtime_activity
                .get()
                .is_some_and(|counted| counted.identity() == activity.identity())
    }
}

/// Which object it is, whatever trait it is seen through.
fn address<T: ?Sized>(shared: &Rc<T>) -> *const () {
    Rc::as_ptr(shared).cast()
}
