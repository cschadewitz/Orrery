//! What an updater proves this daemon idle with (`maintenance.runtime`): the checks of `startDaemon` in
//! packages/daemon/src/server.ts on the execution runtime it was started with.

use std::rc::{Rc, Weak};

use orrery_auth::DaemonAuthOptions;
use orrery_auth::credentials::CredentialStore;
use orrery_auth::ownership::OwnershipStore;
use orrery_base::{OrreryError, Result, json};
use orrery_control::execution_runtime::{DaemonExecutionRuntime, RuntimeOrchestrator};
use orrery_control::maintenance::{Maintenance, RuntimeProof, UnfinishedWork};
use orrery_control::runtime_activity::{ActivitySnapshot, RuntimeActivity};
use orrery_model::RunStatus;
use orrery_protocol::generated::maintenance::{RuntimeDrainResultUnfinished, RuntimeDrainResultUnfinishedStatus};
use orrery_protocol::{HelloResultIdentity, RUNTIME_MAINTENANCE_TARGET_SCHEMA, RuntimeActivityReason};
use orrery_run::live_input::LiveExecution as _;

use crate::methods::MethodSources;

/// How many runs a proof looks at. A longer list cannot establish quiescence.
const MAX_INVENTORY: usize = 4096;

/// The runtime of a daemon that may be proved idle: one with token authentication and an identity that
/// an updater can name.
pub(crate) struct RuntimeIdle {
    runtime: Rc<DaemonExecutionRuntime>,
    identity: HelloResultIdentity,
    credentials: Rc<CredentialStore>,
    ownership: OwnershipStore,
    pub(crate) proof: RuntimeProof,
}

/// `===`, for two views of one object.
fn same<A: ?Sized, B: ?Sized>(a: &Rc<A>, b: &Rc<B>) -> bool {
    std::ptr::addr_eq(Rc::as_ptr(a), Rc::as_ptr(b))
}

impl RuntimeIdle {
    pub(crate) fn new(
        runtime: Option<Rc<DaemonExecutionRuntime>>,
        auth: &DaemonAuthOptions,
        identity: Option<&HelloResultIdentity>,
    ) -> Option<RuntimeIdle> {
        let (runtime, token, identity) = (runtime?, auth.token()?, identity?);
        let target = json!({
            "workspaceId": identity.workspace_id,
            "instanceId": identity.instance_id,
            "processId": std::process::id(),
        });
        let proof = RuntimeProof {
            activity: runtime.activity().clone(),
            target: RUNTIME_MAINTENANCE_TARGET_SCHEMA.read(&target).ok()?,
            unfinished: Some(unfinished(&runtime)),
        };
        Some(RuntimeIdle {
            identity: identity.clone(),
            credentials: token.credentials.clone(),
            ownership: token.ownership.clone(),
            runtime,
            proof,
        })
    }

    /// Let the runtime's activity see the whole daemon, and be closed by its maintenance. The activity
    /// outlives neither: it holds the runtime and the models only weakly.
    pub(crate) fn bind(self, sources: &Rc<MethodSources>, maintenance: &Maintenance) -> Result<()> {
        let activity = self.proof.activity.clone();
        let (runtime, sources) = (Rc::downgrade(&self.runtime), Rc::downgrade(sources));
        let bound = Bound {
            runtime,
            sources,
            identity: self.identity,
            credentials: self.credentials,
            ownership: self.ownership,
        };
        let maintenance = maintenance.clone();
        activity.bind(
            move || Ok(bound.snapshot()),
            // What cannot be read is closed.
            move || maintenance.existing_work_closed().unwrap_or(true),
        )
    }
}

/// The runs that have not ended.
fn unfinished(runtime: &Rc<DaemonExecutionRuntime>) -> orrery_control::maintenance::ReadUnfinished {
    let runtime = Rc::downgrade(runtime);
    Rc::new(move || {
        let runtime = runtime.clone();
        Box::pin(async move {
            let orchestrator = runtime.upgrade().and_then(|runtime| runtime.orchestrator());
            let orchestrator = orchestrator.ok_or_else(|| OrreryError::plain("the orchestrator is gone"))?;
            let ids = orchestrator.list_runs().await?;
            let mut work = UnfinishedWork {
                unfinished: Vec::new(),
                truncated: ids.len() > MAX_INVENTORY,
            };
            if work.truncated {
                return Ok(work);
            }
            for run_id in ids {
                let Some(status) = unfinished_status(orchestrator.get_summary(&run_id).await?.status) else {
                    continue;
                };
                match work.unfinished.iter_mut().find(|group| group.status == status) {
                    Some(group) => group.count += 1,
                    None => work.unfinished.push(RuntimeDrainResultUnfinished { status, count: 1 }),
                }
            }
            Ok(work)
        })
    })
}

fn unfinished_status(status: RunStatus) -> Option<RuntimeDrainResultUnfinishedStatus> {
    match status {
        RunStatus::Completed | RunStatus::Failed | RunStatus::Cancelled => None,
        RunStatus::Created => Some(RuntimeDrainResultUnfinishedStatus::Created),
        RunStatus::Running => Some(RuntimeDrainResultUnfinishedStatus::Running),
        RunStatus::Waiting => Some(RuntimeDrainResultUnfinishedStatus::Waiting),
        RunStatus::Paused => Some(RuntimeDrainResultUnfinishedStatus::Paused),
    }
}

/// What the activity reads.
struct Bound {
    runtime: Weak<DaemonExecutionRuntime>,
    sources: Weak<MethodSources>,
    identity: HelloResultIdentity,
    credentials: Rc<CredentialStore>,
    ownership: OwnershipStore,
}

impl Bound {
    fn snapshot(&self) -> ActivitySnapshot {
        let (runtime, sources) = (self.runtime.upgrade(), self.sources.upgrade());
        let orchestrator = runtime.as_ref().and_then(|runtime| runtime.orchestrator());
        let available = match (&runtime, &orchestrator, &sources) {
            (Some(runtime), Some(orchestrator), Some(sources)) => self.serves(runtime, orchestrator, sources),
            _ => false,
        };
        let (attached, renewing) = orchestrator.map_or((0, 0), |orchestrator| {
            (
                orchestrator.attached_execution_count(),
                orchestrator.lease_activity_count(),
            )
        });
        let (asked, origins) = runtime.map_or((0, 0), |runtime| {
            (runtime.port().pending_count(), runtime.origin_count())
        });
        let continuing = sources.and_then(|sources| Some(sources.continuation_admissions.as_ref()?.task_count()));
        let counted = [
            (attached, RuntimeActivityReason::Execution),
            (asked, RuntimeActivityReason::Callback),
            (origins + renewing, RuntimeActivityReason::Renewal),
            (continuing.unwrap_or(0), RuntimeActivityReason::Continuation),
        ];
        let active = counted.into_iter().filter(|(count, _)| *count > 0);
        ActivitySnapshot {
            available,
            active: active.map(|(_, reason)| reason).collect(),
        }
    }

    /// Whether everything that can start or continue work here counts itself in this one activity. A
    /// part that does not would let a busy daemon be proved idle.
    fn serves(
        &self,
        runtime: &Rc<DaemonExecutionRuntime>,
        orchestrator: &Rc<dyn RuntimeOrchestrator>,
        sources: &MethodSources,
    ) -> bool {
        let (Some(requests), Some(admissions), Some(continuations), Some(control)) = (
            &sources.request_submissions,
            &sources.admission_retries,
            &sources.continuation_admissions,
            &sources.control,
        ) else {
            return false;
        };
        let counted =
            |activity: Option<&RuntimeActivity>| activity.is_some_and(|activity| activity.is_same(runtime.activity()));
        let engine_activity = orchestrator.runtime_activity();
        runtime.available()
            && runtime.workspace_id() == Some(&self.identity.workspace_id)
            && runtime.port().instance_id() == self.identity.instance_id
            && runtime.matches_authentication(&self.credentials, &self.ownership)
            && sources.source.is_some()
            && engine_activity.is_some_and(|activity| same(&activity, runtime.execution_activity()))
            && orchestrator.live_input().is_some_and(|live| same(&live, runtime))
            && counted(requests.runtime_activity())
            && (requests.execution_orchestrator()).is_some_and(|executing| same(executing, orchestrator))
            && counted(admissions.runtime_activity())
            && same(admissions.execution_orchestrator(), orchestrator)
            && counted(continuations.runtime_activity())
            && same(continuations.execution_orchestrator(), orchestrator)
            && same(continuations.execution_runtime(), runtime)
            && same(control.execution_orchestrator(), orchestrator)
    }
}
