//! Authenticated direct admission and the receipts of admissions, by their fixed kind. From
//! packages/daemon/src/admission-retry.ts. An admission never waits for the execution of its run.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::admission_execution::{AdmissionExecutionStatus, read_admission_execution_status};
use orrery_admission::admission_retry::RegisteredRetryClaims;
use orrery_admission::checkpoint_admission::{
    CheckpointAdmissionAuthority, CheckpointAdmissionCommand, CheckpointAdmissionResult, CheckpointAdmissionService,
};
use orrery_admission::direct_admission::{DirectAdmissionCaller, DirectAdmissionService};
use orrery_admission::program::RequestSubmissionService;
use orrery_auth::errors::{auth_forbidden, workflow_not_found};
use orrery_auth::guard::Authorizer;
use orrery_auth::principal::{Permission, Principal, holds, workflow_allowed};
use orrery_base::{ErrorCode, Json, OrreryError, Promise, Result, Subscription, Work, carry, json, spawn};
use orrery_js::json::{from_value, to_value};
use orrery_model::MutationActor;
use orrery_model::admission_retry::{
    RetryAuthority, RetryLookup, RetryOperationKind, RetryOptions, RetryResult, serialize_in_journal_order,
};
use orrery_model::submission::{
    DirectAdmissionAuthority, DirectAdmissionCommand, DirectAdmissionResult, RunAdmissionVerifier, SubmissionAuthority,
};
use orrery_protocol::{AdmissionExpectedScope, RuntimeActivityReason};
use orrery_run::orchestrator::{Orchestrator, OrchestratorControl, run_lease_resource};
use serde::Serialize;

use crate::faults::refused;
use crate::maintenance::Maintenance;
use crate::principals::{LivePrincipal, attribute_admitted};
use crate::request_submission::{ExecuteRun, PrincipalSubmissionAuthority, ResumeAuthority};
use crate::runtime_activity::RuntimeActivity;

/// The authority of an authenticated caller to admit runs.
#[derive(Clone)]
pub struct PrincipalAdmissionAuthority {
    pub workspace_id: String,
    pub actor: MutationActor,
    pub principal: LivePrincipal,
    pub authorizer: Rc<Authorizer>,
}

fn given(id: &Option<String>) -> bool {
    id.as_ref().is_some_and(|id| !id.is_empty())
}

impl PrincipalAdmissionAuthority {
    async fn check(&self, command: Option<&DirectAdmissionCommand>) -> Result<Principal> {
        let principal = (self.principal)().await?;
        if principal.id != self.actor.principal_id || !holds(&principal, Permission::RunsStart) {
            return Err(auth_forbidden());
        }
        if let Some(command) = command {
            if !workflow_allowed(&principal.scope, &command.workflow_id) {
                return Err(workflow_not_found(&command.workflow_id));
            }
            let (reads, writes) = (
                holds(&principal, Permission::PlanRead),
                holds(&principal, Permission::PlanWrite),
            );
            if (given(&command.request_id) && !reads) || (given(&command.work_item_id) && !(reads && writes)) {
                return Err(auth_forbidden());
            }
        }
        Ok(principal)
    }
}

#[async_trait(?Send)]
impl DirectAdmissionAuthority for PrincipalAdmissionAuthority {
    fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    fn actor(&self) -> &MutationActor {
        &self.actor
    }

    async fn authorize(&self, command: &DirectAdmissionCommand) -> Result<()> {
        self.check(Some(command)).await.map(drop)
    }

    async fn on_run_admitted(&self, run_id: &str) -> Result<()> {
        let principal = self.check(None).await?;
        attribute_admitted(
            &self.authorizer,
            run_id,
            &principal,
            "Run ownership could not be persisted",
        )
        .await
    }

    fn verifier(&self) -> Option<&dyn RunAdmissionVerifier> {
        Some(self)
    }
}

#[async_trait(?Send)]
impl RunAdmissionVerifier for PrincipalAdmissionAuthority {
    async fn verify_run_admitted(&self, run_id: &str) -> Result<()> {
        let principal = self.check(None).await?;
        self.authorizer.runs.ownership.verify(run_id, &principal.id).await?;
        self.check(None).await.map(drop)
    }
}

/// A checkpoint attempt's authority (#357): a direct admission's, for the source run's workflow (and
/// its request and work item), because an attempt is a new run of it. Whether this principal may recover
/// that run at all (it started it) is the engine's own check.
struct CheckpointAuthority {
    direct: Rc<dyn DirectAdmissionAuthority>,
    orchestrator: Rc<dyn OrchestratorControl>,
}

#[async_trait(?Send)]
impl CheckpointAdmissionAuthority for CheckpointAuthority {
    fn workspace_id(&self) -> &str {
        self.direct.workspace_id()
    }

    fn actor(&self) -> &MutationActor {
        self.direct.actor()
    }

    async fn authorize(&self, command: &CheckpointAdmissionCommand) -> Result<()> {
        let source = self.orchestrator.get_summary(&command.run_id).await?;
        let command = DirectAdmissionCommand {
            workflow_id: source.workflow_id,
            request_id: source.request_id,
            work_item_id: source.work_item_id,
            ..DirectAdmissionCommand::default()
        };
        self.direct.authorize(&command).await
    }

    async fn on_run_admitted(&self, run_id: &str) -> Result<()> {
        self.direct.on_run_admitted(run_id).await
    }

    fn verifier(&self) -> Option<&dyn RunAdmissionVerifier> {
        self.direct.verifier()
    }
}

/// What one authenticated call may do with admissions.
#[async_trait(?Send)]
pub trait AdmissionAuthorities {
    fn principal_id(&self) -> &str;
    fn workspace_id(&self) -> &str;
    fn execution_authority(&self) -> ResumeAuthority {
        None
    }
    /// Rechecks live authentication and grants before a lookup by id, missing ids included.
    async fn check(&self) -> Result<()>;
    async fn request(&self) -> Result<Rc<dyn SubmissionAuthority>>;
    async fn direct(&self) -> Result<Rc<dyn DirectAdmissionAuthority>>;
}

/// The authorities of a caller with a credential.
pub struct CredentialAuthorities {
    pub direct: PrincipalAdmissionAuthority,
    pub execution: ResumeAuthority,
}

#[async_trait(?Send)]
impl AdmissionAuthorities for CredentialAuthorities {
    fn principal_id(&self) -> &str {
        &self.direct.actor.principal_id
    }

    fn workspace_id(&self) -> &str {
        &self.direct.workspace_id
    }

    fn execution_authority(&self) -> ResumeAuthority {
        self.execution.clone()
    }

    async fn check(&self) -> Result<()> {
        if holds(&(self.direct.principal)().await?, Permission::RunsStart) {
            Ok(())
        } else {
            Err(auth_forbidden())
        }
    }

    async fn request(&self) -> Result<Rc<dyn SubmissionAuthority>> {
        let PrincipalAdmissionAuthority {
            workspace_id,
            actor,
            principal,
            authorizer,
        } = self.direct.clone();
        Ok(Rc::new(PrincipalSubmissionAuthority {
            workspace_id,
            principal,
            authorizer,
            actor,
        }))
    }

    async fn direct(&self) -> Result<Rc<dyn DirectAdmissionAuthority>> {
        Ok(Rc::new(self.direct.clone()))
    }
}

/// The submission service's part in the receipt of a submission: its claim is recovered and inspected
/// with an authority that the service holds for the duration of `work`.
#[async_trait(?Send)]
pub trait SubmissionReceipts {
    async fn with_retry_authority(&self, authority: Rc<dyn SubmissionAuthority>, work: Work<'_>) -> Result<()>;
}

#[async_trait(?Send)]
impl SubmissionReceipts for RequestSubmissionService {
    async fn with_retry_authority(&self, authority: Rc<dyn SubmissionAuthority>, work: Work<'_>) -> Result<()> {
        RequestSubmissionService::with_retry_authority(self, authority, work()).await
    }
}

/// A submission's authority as the claim store sees it.
struct SubmissionCaller(Rc<dyn SubmissionAuthority>);

#[async_trait(?Send)]
impl RetryAuthority for SubmissionCaller {
    fn principal_id(&self) -> &str {
        &self.0.actor().principal_id
    }

    fn workspace_id(&self) -> &str {
        self.0.workspace_id()
    }

    async fn authorize(&self, command: &Json) -> Result<()> {
        let mut command = command.clone();
        // A compacted claim (#399) keeps only the fields that grants are about, not the Request's text.
        if let Some(fields) = command.as_object_mut() {
            for text in ["title", "body"] {
                fields.entry(text).or_insert_with(|| "".into());
            }
        }
        let command = from_value(command).map_err(OrreryError::foreign)?;
        self.0.authorize(&command).await
    }
}

pub struct AdmissionRetryOptions {
    pub runtime_activity: Option<RuntimeActivity>,
    pub claims: Rc<RegisteredRetryClaims>,
    pub requests: Rc<dyn SubmissionReceipts>,
    pub direct: Rc<DirectAdmissionService>,
    /// Checkpoint attempts (#357); absent means `runs.recover` is not offered.
    pub checkpoints: Option<Rc<CheckpointAdmissionService>>,
    pub orchestrator: Rc<dyn OrchestratorControl>,
    pub execute: ExecuteRun,
    pub check_resume_authority: Option<ExecuteRun>,
    pub execution_failed: Rc<dyn Fn(&str, &OrreryError)>,
}

/// An admission's receipt with the id of its operation.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Admitted {
    #[serde(flatten, serialize_with = "serialize_in_journal_order")]
    pub result: DirectAdmissionResult,
    pub operation_id: String,
}

struct Inner {
    options: AdmissionRetryOptions,
    verifying: RefCell<HashMap<u64, Promise<()>>>,
    next: Cell<u64>,
    closing: RefCell<Option<Promise<()>>>,
}

/// Every clone is the same model.
#[derive(Clone)]
pub struct AdmissionRetryModel(Rc<Inner>);

fn accepted(result: &Json) -> Option<&str> {
    let text = |name: &str| result.get(name).and_then(Json::as_str);
    text("runId").filter(|_| text("state") == Some("accepted"))
}

impl AdmissionRetryModel {
    pub fn new(options: AdmissionRetryOptions) -> Self {
        AdmissionRetryModel(Rc::new(Inner {
            options,
            verifying: RefCell::default(),
            next: Cell::default(),
            closing: RefCell::default(),
        }))
    }

    pub fn runtime_activity(&self) -> Option<&RuntimeActivity> {
        self.0.options.runtime_activity.as_ref()
    }

    pub fn execution_orchestrator(&self) -> &Rc<dyn OrchestratorControl> {
        &self.0.options.orchestrator
    }

    pub fn supports_checkpoints(&self) -> bool {
        self.0.options.checkpoints.is_some()
    }

    fn enter(&self, reason: RuntimeActivityReason, new_admission: bool) -> Result<Option<Subscription>> {
        let activity = self.0.options.runtime_activity.as_ref();
        activity
            .map(|activity| activity.enter(reason, new_admission))
            .transpose()
    }

    pub async fn admit(
        &self,
        command: &DirectAdmissionCommand,
        retry: RetryOptions,
        authority: Rc<dyn DirectAdmissionAuthority>,
    ) -> Result<Admitted> {
        match self.admit_retry(command, retry, authority).await? {
            RetryResult::Resolved {
                operation_id, result, ..
            } => Ok(Admitted { result, operation_id }),
            response => {
                Err(OrreryError::new(ErrorCode::RunState, "Run admission is in progress")
                    .with_details(to_value(&response)))
            }
        }
    }

    pub async fn admit_retry(
        &self,
        command: &DirectAdmissionCommand,
        retry: RetryOptions,
        authority: Rc<dyn DirectAdmissionAuthority>,
    ) -> Result<RetryResult<DirectAdmissionResult>> {
        let _dispatch = self.enter(RuntimeActivityReason::Dispatch, true)?;
        let direct = &self.0.options.direct;
        let response = direct.admit_run(command, retry, authority.clone()).await?;
        if let Some(DirectAdmissionResult::Accepted { run_id, .. }) = response.result() {
            self.dispatch(response.operation_id(), run_id, authority, None)?;
        }
        Ok(response)
    }

    fn checkpoint_authority(&self, direct: Rc<dyn DirectAdmissionAuthority>) -> Rc<dyn CheckpointAdmissionAuthority> {
        Rc::new(CheckpointAuthority {
            direct,
            orchestrator: self.0.options.orchestrator.clone(),
        })
    }

    /// Start a checkpoint attempt of a failed run (#357): one per idempotency key, then driven here
    /// under the same first-attachment policy as an admitted run. A refused recovery (`RECOVERY_BLOCKED`,
    /// `RUN_STATE`) fails before anything is written.
    pub async fn recover(
        &self,
        command: &CheckpointAdmissionCommand,
        retry: RetryOptions,
        authorities: &dyn AdmissionAuthorities,
    ) -> Result<RetryResult<CheckpointAdmissionResult>> {
        let Some(checkpoints) = &self.0.options.checkpoints else {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "Checkpoint attempts are not configured",
            ));
        };
        let _dispatch = self.enter(RuntimeActivityReason::Dispatch, true)?;
        let authority = self.checkpoint_authority(authorities.direct().await?);
        let response = checkpoints.start_attempt(command, retry, authority.clone()).await?;
        if let Some(CheckpointAdmissionResult::Accepted { run_id, .. }) = response.result() {
            self.dispatch_checkpoint(checkpoints, response.operation_id(), run_id, authority, None)?;
        }
        Ok(response)
    }

    /// A direct admission's receipt by its idempotency key, or `Absent`; never claims (#883).
    pub async fn find(
        &self,
        idempotency_key: &str,
        authorities: &dyn AdmissionAuthorities,
    ) -> Result<RetryLookup<Json>> {
        authorities.check().await?;
        let authority = authorities.direct().await?;
        let caller = DirectAdmissionCaller(authority.clone());
        let found = self
            .0
            .options
            .claims
            .find(RetryOperationKind::RunAdmit, idempotency_key, &caller);
        self.0.options.direct.with_retry_authority(authority, found).await
    }

    /// Fence a direct admission's idempotency key (#883): afterwards no `runs.admit` under it can admit a
    /// run. Answers the admission already under the key when there is one (so the caller can cancel its
    /// run), else the fence's own `fenced` receipt.
    pub async fn fence(
        &self,
        idempotency_key: &str,
        workflow_id: &str,
        authorities: &dyn AdmissionAuthorities,
    ) -> Result<RetryLookup<Json>> {
        let existing = self.find(idempotency_key, authorities).await?;
        if existing != RetryLookup::Absent {
            return Ok(existing);
        }
        let authority = authorities.direct().await?;
        let retry = RetryOptions {
            idempotency_key: Some(idempotency_key.to_owned()),
        };
        let error = match self.0.options.direct.fence(workflow_id, retry, authority).await {
            Ok(fence) => {
                return Ok(RetryLookup::Found(fence.try_map(|receipt| Ok(to_value(&receipt)))?));
            }
            Err(error) if error.is(ErrorCode::RetryConflict) => error,
            Err(error) => return Err(error),
        };
        // An admission claimed the key between the lookup and the fence: answer it instead.
        match self.find(idempotency_key, authorities).await? {
            RetryLookup::Absent => Err(error),
            raced => Ok(raced),
        }
    }

    async fn kind_of(&self, operation_id: &str, authorities: &dyn AdmissionAuthorities) -> Result<RetryOperationKind> {
        let claims = &self.0.options.claims;
        claims
            .operation_kind(operation_id, authorities.principal_id(), authorities.workspace_id())
            .await
    }

    /// The operator endpoints carry request and direct receipts only: a checkpoint attempt's
    /// (`run.recover`) is refused there before any lookup that could reconcile it (#357), and stays on
    /// `admissions.get` / `admissions.reconcile`.
    pub async fn refuse_checkpoint_receipt(
        &self,
        operation_id: &str,
        authorities: &dyn AdmissionAuthorities,
    ) -> Result<()> {
        authorities.check().await?;
        if self.kind_of(operation_id, authorities).await? != RetryOperationKind::RunRecover {
            return Ok(());
        }
        Err(OrreryError::new(
            ErrorCode::NotSupported,
            "A checkpoint attempt's receipt is read and reconciled through admissions.get and admissions.reconcile",
        )
        .with_details(json!({ "operationId": operation_id })))
    }

    pub async fn inspect(
        &self,
        operation_id: &str,
        authorities: &dyn AdmissionAuthorities,
    ) -> Result<RetryResult<Json>> {
        self.receipt(operation_id, authorities, None, None).await
    }

    /// `new_admission` is the maintenance fence for work that can create a run: reconciling a checkpoint
    /// attempt's receipt can create its reserved run, so it is refused while new admission is closed (a
    /// drain), exactly as `runs.recover` is. Inspection never needs it.
    pub async fn reconcile(
        &self,
        operation_id: &str,
        authorities: &dyn AdmissionAuthorities,
        new_admission: &dyn Fn() -> Result<()>,
        expected_kind: Option<RetryOperationKind>,
    ) -> Result<RetryResult<Json>> {
        self.receipt(operation_id, authorities, Some(new_admission), expected_kind)
            .await
    }

    /// `recover` is the fence for new admissions when the receipt is reconciled, `None` when it is only
    /// inspected.
    async fn receipt(
        &self,
        operation_id: &str,
        authorities: &dyn AdmissionAuthorities,
        recover: Option<&dyn Fn() -> Result<()>>,
        expected_kind: Option<RetryOperationKind>,
    ) -> Result<RetryResult<Json>> {
        authorities.check().await?;
        let kind = self.kind_of(operation_id, authorities).await?;
        // A caller that named the kind it means (#357) is refused before any dispatch below can
        // reconcile, create or drive another kind of admission.
        if let Some(expected) = expected_kind.filter(|expected| *expected != kind) {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                format!("This admission is not a {} receipt", expected.as_str()),
            )
            .with_details(json!({ "operationId": operation_id })));
        }
        let options = &self.0.options;
        match (kind, &options.checkpoints) {
            (RetryOperationKind::RequestSubmit, _) => {
                let authority = authorities.request().await?;
                let caller = Rc::new(SubmissionCaller(authority.clone()));
                let read = async || self.claim(operation_id, caller, recover.is_some()).await;
                carry(read, async |work| {
                    options.requests.with_retry_authority(authority, work).await
                })
                .await
            }
            (RetryOperationKind::RunAdmit, _) => {
                let authority = authorities.direct().await?;
                let caller = Rc::new(DirectAdmissionCaller(authority.clone()));
                let read = async {
                    let result = self.claim(operation_id, caller, recover.is_some()).await?;
                    if recover.is_some()
                        && let Some(run_id) = self.unattached(&result, authorities).await?
                    {
                        let execution = authorities.execution_authority();
                        self.dispatch(operation_id, &run_id, authority.clone(), execution)?;
                    }
                    Ok(result)
                };
                options.direct.with_retry_authority(authority.clone(), read).await
            }
            (RetryOperationKind::RunRecover, Some(checkpoints)) => {
                let authority = self.checkpoint_authority(authorities.direct().await?);
                let result = match recover {
                    Some(new_admission) => {
                        new_admission()?;
                        checkpoints.reconcile(operation_id, authority.clone()).await?
                    }
                    None => checkpoints.inspect(operation_id, authority.clone()).await?,
                };
                let result = result.try_map(|receipt| Ok(to_value(&receipt)))?;
                if recover.is_some()
                    && let Some(run_id) = self.unattached(&result, authorities).await?
                {
                    let execution = authorities.execution_authority();
                    self.dispatch_checkpoint(checkpoints, operation_id, &run_id, authority, execution)?;
                }
                Ok(result)
            }
            // Revisions, continuations and operator commands have their own methods for this.
            _ => Err(OrreryError::new(
                ErrorCode::NotSupported,
                "This operation's receipt dispatcher is not installed",
            )),
        }
    }

    async fn claim(
        &self,
        operation_id: &str,
        caller: Rc<dyn RetryAuthority>,
        recover: bool,
    ) -> Result<RetryResult<Json>> {
        let claims = &self.0.options.claims;
        if recover {
            claims.reconcile(operation_id, caller).await
        } else {
            claims.inspect(operation_id, &*caller).await
        }
    }

    /// The accepted run of a reconciled receipt that nothing ever drove, once this caller may drive it.
    async fn unattached(
        &self,
        result: &RetryResult<Json>,
        authorities: &dyn AdmissionAuthorities,
    ) -> Result<Option<String>> {
        let Some(run_id) = result.result().and_then(accepted) else {
            return Ok(None);
        };
        let options = &self.0.options;
        if !never_attached(&*options.orchestrator, run_id).await? {
            return Ok(None);
        }
        if let Some(check) = &options.check_resume_authority {
            check(run_id.to_owned(), authorities.execution_authority()).await?;
        }
        Ok(Some(run_id.to_owned()))
    }

    fn dispatch(
        &self,
        operation_id: &str,
        run_id: &str,
        authority: Rc<dyn DirectAdmissionAuthority>,
        execution: ResumeAuthority,
    ) -> Result<()> {
        let (own, operation_id) = (self.clone(), operation_id.to_owned());
        let still_accepted = async move {
            let options = &own.0.options;
            let caller = DirectAdmissionCaller(authority.clone());
            let current = options.claims.inspect(&operation_id, &caller);
            let current = options.direct.with_retry_authority(authority, current).await?;
            Ok(current.result().and_then(accepted).is_some())
        };
        self.attach(run_id, still_accepted, execution)
    }

    fn dispatch_checkpoint(
        &self,
        checkpoints: &Rc<CheckpointAdmissionService>,
        operation_id: &str,
        run_id: &str,
        authority: Rc<dyn CheckpointAdmissionAuthority>,
        execution: ResumeAuthority,
    ) -> Result<()> {
        let (checkpoints, operation_id) = (checkpoints.clone(), operation_id.to_owned());
        let still_accepted = async move {
            let current = checkpoints.inspect(&operation_id, authority).await?;
            Ok(matches!(
                current.result(),
                Some(CheckpointAdmissionResult::Accepted { .. })
            ))
        };
        self.attach(run_id, still_accepted, execution)
    }

    fn closing(&self) -> bool {
        self.0.closing.borrow().is_some()
    }

    /// Verify the receipt is still accepted, then attach execution once if nothing ever has.
    fn attach(
        &self,
        run_id: &str,
        still_accepted: impl Future<Output = Result<bool>> + 'static,
        execution: ResumeAuthority,
    ) -> Result<()> {
        if self.closing() {
            return Ok(());
        }
        let dispatch = self.enter(RuntimeActivityReason::Dispatch, false)?;
        let (own, run_id, id) = (self.clone(), run_id.to_owned(), self.0.next.get());
        self.0.next.set(id + 1);
        // The verification is held before it can run. It reads and synchronizes durable evidence even
        // for the replay of a run that has started.
        let (verification, settled) = Promise::with_resolver();
        self.0.verifying.borrow_mut().insert(id, verification);
        spawn(async move {
            let verified = own.verify(&run_id, still_accepted, execution).await;
            drop(dispatch);
            own.0.verifying.borrow_mut().remove(&id);
            if let Err(error) = verified {
                (own.0.options.execution_failed)(&run_id, &error);
            }
            settled.resolve(());
        });
        Ok(())
    }

    async fn verify(
        &self,
        run_id: &str,
        still_accepted: impl Future<Output = Result<bool>>,
        execution: ResumeAuthority,
    ) -> Result<()> {
        if self.closing() || !still_accepted.await? || self.closing() {
            return Ok(());
        }
        let options = &self.0.options;
        if !never_attached(&*options.orchestrator, run_id).await? || self.closing() {
            return Ok(());
        }
        // Execution has its own run lease and lifecycle. Shutdown settles the verification of receipts,
        // without waiting for a workflow or cancelling it.
        let running = self.enter(RuntimeActivityReason::Execution, false)?;
        let (own, run_id) = (self.clone(), run_id.to_owned());
        spawn(async move {
            let options = &own.0.options;
            if let Err(error) = (options.execute)(run_id.clone(), execution).await {
                (options.execution_failed)(&run_id, &error);
            }
            drop(running);
        });
        Ok(())
    }

    /// Fence automatic attachment and settle its evidence reads, including queued work.
    pub fn close(&self) -> Promise<()> {
        let mut closing = self.0.closing.borrow_mut();
        let verifying = || self.0.verifying.borrow().values().cloned().collect::<Vec<_>>();
        closing
            .get_or_insert_with(|| {
                let verifying = verifying();
                Promise::spawn(async move {
                    for verification in verifying {
                        verification.await;
                    }
                })
            })
            .clone()
    }
}

/// Only a verified admission policy that nothing attempted permits dispatch; the lease fence of the run
/// checks it again.
pub async fn never_attached(orchestrator: &(impl Orchestrator + ?Sized), run_id: &str) -> Result<bool> {
    let stores = orchestrator.stores();
    let status = read_admission_execution_status(stores, run_id).await;
    if !matches!(status, AdmissionExecutionStatus::Ready(_)) {
        return Ok(false);
    }
    Ok(stores.leases.get(&run_lease_resource(run_id)).await?.is_none())
}

/// The maintenance fence for a call that can admit new work part-way (reconciling a reserved checkpoint
/// attempt): it fails, as the dispatch wrapper does for `runs.admit`, while new admission is closed. It
/// lets everything through when this daemon has no maintenance boundary.
pub fn new_admission_fence(maintenance: Option<&Maintenance>) -> impl Fn() -> Result<()> + use<> {
    let maintenance = maintenance.cloned();
    move || match &maintenance {
        Some(maintenance) if maintenance.admission_closed()? => Err(refused("Update admission is closed; retry later")),
        _ => Ok(()),
    }
}

/// A client's guard, never authority: it fails before the admission and is no part of what a retry
/// compares.
pub async fn check_admission_scope(
    expected: Option<&AdmissionExpectedScope>,
    authorities: &dyn AdmissionAuthorities,
) -> Result<()> {
    authorities.check().await?;
    let mine = expected.is_none_or(|expected| {
        expected.principal_id == authorities.principal_id() && expected.workspace_id == authorities.workspace_id()
    });
    if mine { Ok(()) } else { Err(auth_forbidden()) }
}
