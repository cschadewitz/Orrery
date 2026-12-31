//! Authenticated, protected continuation admission, from packages/daemon/src/continuation-admission.ts.
//! A locator is never an acceptance record.

mod attach;
mod boundary;
mod journal;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_admission::admission_retry::RegisteredRetryClaims;
use orrery_admission::continuation_admission::{
    ContinuationAdmissionService, ContinuationDispatch, ContinuationEntry, ContinuationJournal, ContinuationRuntime,
};
use orrery_auth::errors::auth_forbidden;
use orrery_auth::guard::Authorizer;
use orrery_auth::principal::{Permission, holds};
use orrery_auth::resources::RunAccessKind;
use orrery_base::{AsyncLocal, ErrorCode, Json, OrreryError, Promise, Result, Subscription, finish, next_turn, spawn};
use orrery_js::json;
use orrery_model::admission_retry::{RetryAuthority, RetryOptions, RetryResult};
use orrery_model::continuation_admission::{
    ContinuationBlock, ContinuationCommand, ContinuationReceipt, ContinuationService, ContinuationState,
};
use orrery_protocol::RuntimeActivityReason;
use orrery_protocol::errors::ProtocolFault;
use orrery_run::live_input::{Execute, LiveExecution};
use orrery_run::model::RunState;
use orrery_run::orchestrator::{ContinuationRuns, run_lease_resource};
use orrery_store::{ContinuationLocator, ContinuationLocatorStore, LeaseRequest, Stores, owns_lease, with_ownership};
use orrery_sys::crypto::random_uuid;

use crate::execution_runtime::DaemonExecutionRuntime;
use crate::principals::LivePrincipal;
use crate::request_submission::ResumeAuthority;
use crate::runtime_activity::RuntimeActivity;

/// Who asks for a continuation, looked up again at each step.
#[derive(Clone)]
pub struct ContinuationAccess {
    pub current: LivePrincipal,
    pub workspace_id: String,
    pub authorizer: Rc<Authorizer>,
    pub execution_authority: ResumeAuthority,
}

/// The execution authority a continuation attaches with.
#[async_trait(?Send)]
pub trait ContinuationExecution {
    async fn check_resume_authority(&self, run_id: &str, authority: ResumeAuthority) -> Result<()>;
    async fn with_resume_authority(
        &self,
        run_id: &str,
        authority: ResumeAuthority,
        operation: Execute<'_>,
    ) -> Result<RunState>;
}

#[async_trait(?Send)]
impl ContinuationExecution for DaemonExecutionRuntime {
    async fn check_resume_authority(&self, run_id: &str, authority: ResumeAuthority) -> Result<()> {
        DaemonExecutionRuntime::check_resume_authority(self, run_id, authority).await
    }

    async fn with_resume_authority(
        &self,
        run_id: &str,
        authority: ResumeAuthority,
        operation: Execute<'_>,
    ) -> Result<RunState> {
        LiveExecution::with_resume_authority(self, run_id, authority, operation).await
    }
}

/// Runs what it is given soon, and not at once: `setImmediate` unless a test says otherwise.
pub type Schedule = Rc<dyn Fn(Box<dyn FnOnce()>)>;

pub struct ContinuationAdmissionOptions {
    pub runtime_activity: Option<RuntimeActivity>,
    pub claims: Rc<RegisteredRetryClaims>,
    pub orchestrator: Rc<dyn ContinuationRuns>,
    pub locators: Rc<dyn ContinuationLocatorStore>,
    pub schedule: Option<Schedule>,
    pub execution_runtime: Rc<dyn ContinuationExecution>,
}

/// The caller in whose name the model works now.
struct Scope {
    access: ContinuationAccess,
    principal_id: String,
    grant: Permission,
}

/// The run whose lease an admission holds, while it holds it.
struct AdmissionFence {
    run_id: String,
    active: Cell<bool>,
}

/// Attached to the refusal of a fresh command that came without its run's lease.
#[derive(Clone, Copy, Debug)]
struct FreshFenceRequired;

fn unavailable() -> OrreryError {
    OrreryError::new(ErrorCode::RunState, "Continuation is unavailable")
}

fn stale() -> OrreryError {
    OrreryError::new(ErrorCode::ContinuationStale, "Continuation boundary has changed")
}

/// `error.code`, for the codes a continuation is blocked under.
fn code_of(error: &OrreryError) -> &str {
    match ProtocolFault::of(error) {
        Some(fault) => fault.code.as_str(),
        None if error.is_orrery() => error.code().as_str(),
        None => "",
    }
}

fn authority_unavailable(error: &OrreryError) -> bool {
    code_of(error).starts_with("AUTH_") || error.detail("executionResumeRequired") == Some(&Json::Bool(true))
}

/// Work that goes on after the call that started it.
#[derive(Default)]
struct Tasks {
    running: RefCell<IndexMap<u64, Promise<()>>>,
    next: Cell<u64>,
}

impl Tasks {
    /// `activity` counts the daemon busy until the work has ended.
    fn run(self: &Rc<Self>, activity: Option<Subscription>, work: impl Future<Output = ()> + 'static) {
        let id = self.next.replace(self.next.get() + 1);
        let tasks = self.clone();
        let task = Promise::spawn(async move {
            work.await;
            tasks.running.borrow_mut().shift_remove(&id);
            drop(activity);
        });
        self.running.borrow_mut().insert(id, task);
    }

    fn len(&self) -> usize {
        self.running.borrow().len()
    }

    async fn settle(&self) {
        loop {
            let running: Vec<_> = self.running.borrow().values().cloned().collect();
            if running.is_empty() {
                return;
            }
            futures_util::future::join_all(running).await;
        }
    }
}

/// What the journal, the attachments and the model share.
struct Inner {
    runtime_activity: Option<RuntimeActivity>,
    orchestrator: Rc<dyn ContinuationRuns>,
    locators: Rc<dyn ContinuationLocatorStore>,
    execution_runtime: Rc<dyn ContinuationExecution>,
    scope: AsyncLocal<Scope>,
    admission_fence: AsyncLocal<AdmissionFence>,
    tasks: Rc<Tasks>,
}

/// The implementation of the service's journal and runtime.
#[derive(Clone)]
struct Continuations(Rc<Inner>);

/// The caller of the current scope, as the retry claims authorize it.
struct Caller {
    continuations: Continuations,
    principal_id: String,
    workspace_id: String,
}

#[async_trait(?Send)]
impl RetryAuthority for Caller {
    fn principal_id(&self) -> &str {
        &self.principal_id
    }

    fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    async fn authorize(&self, command: &Json) -> Result<()> {
        let run_id = command.get("runId").and_then(Json::as_str).ok_or_else(auth_forbidden)?;
        let decides = command.get("decision").is_some();
        self.continuations
            .authorize(run_id, Permission::RunsControl, decides)
            .await
    }
}

impl Continuations {
    fn stores(&self) -> &Rc<Stores> {
        self.0.orchestrator.stores()
    }

    fn context(&self) -> Result<Rc<Scope>> {
        self.0.scope.get().ok_or_else(auth_forbidden)
    }

    fn enter(&self, reason: RuntimeActivityReason) -> Result<Option<Subscription>> {
        let activity = self.0.runtime_activity.as_ref();
        activity.map(|activity| activity.enter(reason, false)).transpose()
    }

    async fn authorize(&self, run_id: &str, grant: Permission, decides: bool) -> Result<()> {
        let scope = self.context()?;
        let current = (scope.access.current)().await?;
        let runs = &scope.access.authorizer.runs;
        if current.id != scope.principal_id
            || !holds(&current, grant)
            || (decides && !holds(&current, Permission::InputsAnswer))
            || !runs.allows(&current, run_id, RunAccessKind::Act).await?
        {
            return Err(auth_forbidden());
        }
        Ok(())
    }

    fn authority(&self) -> Result<Rc<dyn RetryAuthority>> {
        let scope = self.context()?;
        Ok(Rc::new(Caller {
            continuations: self.clone(),
            principal_id: scope.principal_id.clone(),
            workspace_id: scope.access.workspace_id.clone(),
        }))
    }

    /// Do `work` as the run's writer. An admission that holds the run already goes on under its lease.
    async fn fenced<T>(&self, run_id: &str, work: impl AsyncFnOnce() -> Result<T>) -> Result<T> {
        let held = self.0.admission_fence.get();
        if held.is_some_and(|fence| fence.active.get() && fence.run_id == run_id) {
            return work().await;
        }
        let holder = format!("ct_{}", random_uuid());
        let request = LeaseRequest {
            resource: run_lease_resource(run_id),
            holder: holder.clone(),
            ttl_ms: None,
            note: None,
        };
        let leases = &*self.stores().leases;
        let lease = leases.acquire(request).await?;
        if !owns_lease(&lease, &holder) {
            return Err(OrreryError::new(ErrorCode::RunLeased, "Run is already attached"));
        }
        let result = with_ownership(leases, &lease, work).await;
        leases.release(&lease).await?;
        result
    }

    /// The entry a locator names, checked against what the locator says of it.
    async fn located(&self, locator: &ContinuationLocator) -> Result<Option<ContinuationEntry>> {
        let entry = self.latest(&locator.run_id, &locator.continuation_id).await?;
        let matches = |entry: &ContinuationEntry| {
            entry.principal_id == locator.principal_id
                && entry.workspace_id == locator.workspace_id
                && entry.receipt.operation_id == locator.operation_id
        };
        match entry {
            Some(entry) if !matches(&entry) => Err(unavailable()),
            entry => Ok(entry),
        }
    }

    async fn block_unavailable(&self, locator: &ContinuationLocator) -> Result<()> {
        let block = async || {
            let Some(entry) = self.located(locator).await? else {
                return Ok(());
            };
            let blocked = ContinuationBlock::AuthorityUnavailable;
            let dispatch = match entry.dispatch {
                ContinuationDispatch::Settled | ContinuationDispatch::Ambiguous => return Ok(()),
                _ if entry.receipt.state == ContinuationState::Blocked
                    && entry.receipt.blocked_reason == Some(blocked) =>
                {
                    return Ok(());
                }
                ContinuationDispatch::Attached => ContinuationDispatch::Ambiguous,
                ContinuationDispatch::Needed => ContinuationDispatch::Needed,
            };
            self.transition(&entry, ContinuationState::Blocked, dispatch, Some(blocked))
                .await
                .map(drop)
        };
        self.fenced(&locator.run_id, block).await
    }
}

pub struct ContinuationAdmissionModel {
    continuations: Continuations,
    service: Rc<ContinuationAdmissionService>,
    schedule: Schedule,
}

impl ContinuationAdmissionModel {
    pub fn new(options: ContinuationAdmissionOptions) -> Result<Rc<Self>> {
        let continuations = Continuations(Rc::new(Inner {
            runtime_activity: options.runtime_activity,
            orchestrator: options.orchestrator,
            locators: options.locators,
            execution_runtime: options.execution_runtime,
            scope: AsyncLocal::new(),
            admission_fence: AsyncLocal::new(),
            tasks: Rc::default(),
        }));
        let journal: Rc<dyn ContinuationJournal> = Rc::new(continuations.clone());
        let runtime: Rc<dyn ContinuationRuntime> = Rc::new(continuations.clone());
        let soon = |work: Box<dyn FnOnce()>| {
            spawn(async move { work() });
        };
        Ok(Rc::new(ContinuationAdmissionModel {
            continuations,
            service: Rc::new(ContinuationAdmissionService::new(options.claims, journal, runtime)?),
            schedule: options.schedule.unwrap_or_else(|| Rc::new(soon)),
        }))
    }

    pub fn runtime_activity(&self) -> Option<&RuntimeActivity> {
        self.continuations.0.runtime_activity.as_ref()
    }

    pub fn execution_orchestrator(&self) -> &Rc<dyn ContinuationRuns> {
        &self.continuations.0.orchestrator
    }

    pub fn execution_runtime(&self) -> &Rc<dyn ContinuationExecution> {
        &self.continuations.0.execution_runtime
    }

    pub fn task_count(&self) -> usize {
        self.continuations.0.tasks.len()
    }

    async fn scoped<T>(
        &self,
        access: &ContinuationAccess,
        grant: Permission,
        work: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        let principal = (access.current)().await?;
        let scope = Scope {
            access: access.clone(),
            principal_id: principal.id,
            grant,
        };
        self.continuations.0.scope.run(Rc::new(scope), work).await
    }

    /// Accept a continuation of a paused run, once per idempotency key. The run goes on after the
    /// answer.
    pub async fn admit(
        self: &Rc<Self>,
        command: ContinuationCommand,
        retry: RetryOptions,
        access: ContinuationAccess,
    ) -> Result<RetryResult<ContinuationReceipt>> {
        let model = self.clone();
        finish(async move {
            let work = async {
                let authority = model.continuations.authority()?;
                let response = model.service.admit(command, retry, authority).await?;
                if let Some(receipt) = response.result()
                    && receipt.state == ContinuationState::Accepted
                {
                    model.dispatch(receipt.continuation_id.clone(), &access)?;
                }
                Ok(response)
            };
            model.scoped(&access, Permission::RunsControl, work).await
        })
        .await
    }

    /// Attach an accepted continuation once its caller has the receipt.
    fn dispatch(self: &Rc<Self>, id: String, access: &ContinuationAccess) -> Result<()> {
        let activity = self.continuations.enter(RuntimeActivityReason::Continuation)?;
        let (model, access) = (self.clone(), access.clone());
        (self.schedule)(Box::new(move || {
            let tasks = model.continuations.0.tasks.clone();
            tasks.run(activity, async move {
                let continuations = &model.continuations;
                // A competing writer or uncertain store read is not loss of authority. Preserve its
                // existing receipt so the original owner can settle it.
                if let Err(error) = model.reconcile(&id, access).await
                    && authority_unavailable(&error)
                    && let Ok(Some(locator)) = continuations.0.locators.read(&id).await
                {
                    let _ = continuations.block_unavailable(&locator).await;
                }
            });
        }));
        Ok(())
    }

    pub async fn inspect(&self, id: &str, access: ContinuationAccess) -> Result<ContinuationReceipt> {
        self.scoped(&access, Permission::RunsRead, self.service.inspect(id))
            .await
    }

    pub async fn reconcile(self: &Rc<Self>, id: &str, access: ContinuationAccess) -> Result<ContinuationReceipt> {
        let (model, id) = (self.clone(), id.to_owned());
        finish(async move {
            let work = async {
                let authority = model.continuations.authority()?;
                model.service.reconcile(&id, authority).await
            };
            model.scoped(&access, Permission::RunsControl, work).await
        })
        .await
    }

    /// Wait during orderly daemon shutdown; admission and reconciliation never await settlement.
    pub async fn drain(&self) {
        // What was admitted just now starts its attachment in the next turn.
        next_turn().await;
        self.continuations.0.tasks.settle().await;
    }

    /// Internal bounded startup recovery. The callback resolves only the sealed original credential.
    pub async fn recover_batch(
        self: &Rc<Self>,
        access_for: impl AsyncFn(ContinuationEntry) -> Result<Option<ContinuationAccess>>,
    ) -> Result<()> {
        let continuations = &self.continuations;
        let _activity = continuations.enter(RuntimeActivityReason::Recovery)?;
        let locators = continuations.0.locators.batch().await?;
        if locators.len() > 100 {
            return Err(unavailable());
        }
        for locator in locators {
            let Some(entry) = continuations.located(&locator).await? else {
                continue;
            };
            // A retry claim is only a discovery candidate. Rebuild the non-authoritative
            // lookup after the existing encrypted marker has been verified and synced.
            continuations.0.locators.bind(&locator).await?;
            let settled = [ContinuationDispatch::Settled, ContinuationDispatch::Ambiguous];
            if settled.contains(&entry.dispatch) {
                continue;
            }
            if let Err(error) = self.recover(&locator, entry, &access_for).await
                && authority_unavailable(&error)
            {
                let _ = continuations.block_unavailable(&locator).await;
            }
        }
        Ok(())
    }

    async fn recover(
        self: &Rc<Self>,
        locator: &ContinuationLocator,
        entry: ContinuationEntry,
        access_for: &impl AsyncFn(ContinuationEntry) -> Result<Option<ContinuationAccess>>,
    ) -> Result<()> {
        let credential_id = entry.actor.as_ref().and_then(|actor| actor.credential_id.clone());
        let credential_id = credential_id.filter(|id| !id.is_empty());
        let access = match &credential_id {
            Some(_) => access_for(entry.clone()).await?,
            None => None,
        };
        if let Some(access) = access {
            let principal = (access.current)().await?;
            if access.workspace_id == entry.workspace_id
                && principal.id == entry.principal_id
                && principal.credential_id == credential_id
            {
                return self.reconcile(&entry.receipt.continuation_id, access).await.map(drop);
            }
        }
        self.continuations.block_unavailable(locator).await
    }

    /// The token a continuation of this run must name now, or none when it is not at a point that can
    /// be continued.
    pub async fn expected_boundary(&self, run_id: &str, access: ContinuationAccess) -> Result<Option<String>> {
        let continuations = &self.continuations;
        let token = async {
            let snapshot = continuations.boundary(run_id).await?;
            let token = continuations.token(run_id, &snapshot.boundary, true).await?;
            continuations.authorize(run_id, Permission::RunsRead, false).await?;
            Ok(token)
        };
        let work = async {
            continuations.authorize(run_id, Permission::RunsRead, false).await?;
            let none = [
                ErrorCode::RunState,
                ErrorCode::ContinuationStale,
                ErrorCode::NotSupported,
            ];
            match token.await {
                Ok(token) => Ok(Some(token)),
                Err(error) if none.into_iter().any(|code| OrreryError::is(&error, code)) => Ok(None),
                Err(error) => Err(error),
            }
        };
        self.scoped(&access, Permission::RunsRead, work).await
    }
}

/// The canonical command as JSON, for an authority.
fn command_json(entry: &ContinuationEntry) -> Json {
    json::to_value(&entry.command)
}
