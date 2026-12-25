//! `requests.submit` over the durable admission service, from
//! packages/daemon/src/request-submission.ts. The methods and the authorization that runs before
//! params are checked are wired where the daemon is composed.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::execute_accepted_submission;
use orrery_admission::program::RequestSubmissionService;
use orrery_auth::errors::{auth_forbidden, workflow_not_found};
use orrery_auth::guard::Authorizer;
use orrery_auth::principal::{Permission, Principal, holds, workflow_allowed};
use orrery_base::{ErrorCode, LocalBoxFuture, OrreryError, Result, Subscription, spawn};
use orrery_model::admission_retry::{RetryOptions, RetryResult};
use orrery_model::submission::{RunAdmissionVerifier, SubmissionAuthority, SubmissionResult, SubmissionService};
use orrery_model::{MutationActor, SubmissionCommand};
use orrery_protocol::RuntimeActivityReason;
use orrery_run::live_input::ExecutionResumeAuthority;
use orrery_run::orchestrator::OrchestratorControl;
use serde::Serialize;

use crate::principals::{LivePrincipal, attribute_admitted};
use crate::runtime_activity::RuntimeActivity;

/// The authority of an authenticated caller to submit Requests.
pub struct PrincipalSubmissionAuthority {
    pub workspace_id: String,
    pub principal: LivePrincipal,
    pub authorizer: Rc<Authorizer>,
    pub actor: MutationActor,
}

impl PrincipalSubmissionAuthority {
    async fn check(&self, command: Option<&SubmissionCommand>) -> Result<Principal> {
        let principal = (self.principal)().await?;
        let granted = holds(&principal, Permission::RunsStart) && holds(&principal, Permission::PlanWrite);
        if principal.id != self.actor.principal_id || !granted {
            return Err(auth_forbidden());
        }
        let workflow = command.and_then(|command| command.workflow_id.as_deref());
        if let Some(id) = workflow.filter(|id| !id.is_empty() && !workflow_allowed(&principal.scope, id)) {
            return Err(workflow_not_found(id));
        }
        Ok(principal)
    }
}

#[async_trait(?Send)]
impl SubmissionAuthority for PrincipalSubmissionAuthority {
    fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    fn actor(&self) -> &MutationActor {
        &self.actor
    }

    async fn authorize(&self, command: &SubmissionCommand) -> Result<()> {
        self.check(Some(command)).await.map(drop)
    }

    async fn on_run_admitted(&self, run_id: &str) -> Result<()> {
        let principal = self.check(None).await?;
        let unstored = "Request ownership could not be persisted";
        attribute_admitted(&self.authorizer, run_id, &principal, unstored).await
    }

    fn verifier(&self) -> Option<&dyn RunAdmissionVerifier> {
        Some(self)
    }
}

#[async_trait(?Send)]
impl RunAdmissionVerifier for PrincipalSubmissionAuthority {
    async fn verify_run_admitted(&self, run_id: &str) -> Result<()> {
        let principal = self.check(None).await?;
        self.authorizer.runs.ownership.verify(run_id, &principal.id).await?;
        self.check(None).await.map(drop)
    }
}

/// `submitRetry`: a submission under an idempotency key, for a service that keeps claims.
#[async_trait(?Send)]
pub trait RetrySubmissions {
    async fn submit_retry(
        &self,
        command: SubmissionCommand,
        retry: RetryOptions,
        authority: Rc<dyn SubmissionAuthority>,
    ) -> Result<RetryResult<SubmissionResult>>;
}

#[async_trait(?Send)]
impl RetrySubmissions for RequestSubmissionService {
    async fn submit_retry(
        &self,
        command: SubmissionCommand,
        retry: RetryOptions,
        authority: Rc<dyn SubmissionAuthority>,
    ) -> Result<RetryResult<SubmissionResult>> {
        RequestSubmissionService::submit_retry(self, &command, retry, authority).await
    }
}

/// The caller's authority to resume a run, when it brought one.
pub type ResumeAuthority = Option<Rc<dyn ExecutionResumeAuthority>>;
/// Drives an admitted run, or checks that it may be driven.
pub type ExecuteRun = Rc<dyn Fn(String, ResumeAuthority) -> LocalBoxFuture<'static, Result<()>>>;

#[derive(Clone)]
pub struct RequestSubmissionOptions {
    pub runtime_activity: Option<RuntimeActivity>,
    pub orchestrator: Option<Rc<dyn OrchestratorControl>>,
    pub service: Rc<dyn SubmissionService>,
    pub retries: Option<Rc<dyn RetrySubmissions>>,
    /// The worker drives and settles accepted roots; no call waits for a workflow.
    pub execute: ExecuteRun,
    /// Reads only, before a renewal. The worker checks again when it attaches under the lease.
    pub check_resume_authority: Option<ExecuteRun>,
    /// Told of background failures of the infrastructure; a failure of the run is in its events.
    pub execution_failed: Rc<dyn Fn(&str)>,
    /// Limits automatic dispatch to runs that were never attached.
    pub should_dispatch: Option<Rc<dyn Fn(String) -> LocalBoxFuture<'static, Result<bool>>>>,
}

/// The answer of `requests.admissions`.
#[derive(Clone, Debug, Serialize)]
pub struct RequestAdmissions {
    pub admissions: Vec<SubmissionResult>,
}

pub struct RequestSubmissionModel {
    options: RequestSubmissionOptions,
}

impl RequestSubmissionModel {
    pub fn new(options: RequestSubmissionOptions) -> Self {
        RequestSubmissionModel { options }
    }

    pub fn runtime_activity(&self) -> Option<&RuntimeActivity> {
        self.options.runtime_activity.as_ref()
    }

    pub fn execution_orchestrator(&self) -> Option<&Rc<dyn OrchestratorControl>> {
        self.options.orchestrator.as_ref()
    }

    fn enter(&self, new_admission: bool) -> Result<Option<Subscription>> {
        let activity = self.options.runtime_activity.as_ref();
        activity
            .map(|activity| activity.enter(RuntimeActivityReason::Dispatch, new_admission))
            .transpose()
    }

    pub async fn submit(
        &self,
        command: SubmissionCommand,
        authority: Rc<dyn SubmissionAuthority>,
        retry: Option<RetryOptions>,
    ) -> Result<SubmissionResult> {
        let _dispatch = self.enter(true)?;
        let result = self.options.service.submit(command, authority.clone(), retry).await?;
        self.start(result, authority, None)
    }

    pub fn can_submit_retry(&self) -> bool {
        self.options.retries.is_some()
    }

    pub async fn submit_retry(
        &self,
        command: SubmissionCommand,
        authority: Rc<dyn SubmissionAuthority>,
        retry: RetryOptions,
    ) -> Result<RetryResult<SubmissionResult>> {
        let _dispatch = self.enter(true)?;
        let Some(retries) = &self.options.retries else {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "Retry admission is not configured",
            ));
        };
        let response = retries.submit_retry(command, retry, authority.clone()).await?;
        if let Some(result) = response.result() {
            self.start(result.clone(), authority, None)?;
        }
        Ok(response)
    }

    pub async fn reconcile(
        &self,
        admission_id: &str,
        authority: Rc<dyn SubmissionAuthority>,
        execution_authority: ResumeAuthority,
    ) -> Result<SubmissionResult> {
        let result = self.options.service.reconcile(admission_id, authority.clone()).await?;
        if let (SubmissionResult::Accepted { run_id, .. }, Some(check)) =
            (&result, &self.options.check_resume_authority)
        {
            check(run_id.clone(), execution_authority.clone()).await?;
        }
        self.start(result, authority, execution_authority)
    }

    pub async fn inspect(
        &self,
        admission_id: &str,
        authority: Rc<dyn SubmissionAuthority>,
    ) -> Result<SubmissionResult> {
        self.options.service.inspect(admission_id, authority).await
    }

    pub async fn list(&self, authority: Rc<dyn SubmissionAuthority>) -> Result<RequestAdmissions> {
        let admissions = self.options.service.list(authority).await?;
        Ok(RequestAdmissions { admissions })
    }

    /// Queue an accepted run and answer its admission at once. A client that failed or restarted can
    /// read the run, or reconcile the admission to resume a root whose worker never started.
    /// Recovery brings the caller's verified authority to resume: the original sealed actor may name
    /// a bootstrap credential that a restart of the daemon ended.
    fn start(
        &self,
        result: SubmissionResult,
        authority: Rc<dyn SubmissionAuthority>,
        execution_authority: ResumeAuthority,
    ) -> Result<SubmissionResult> {
        if let SubmissionResult::Accepted {
            admission_id, run_id, ..
        } = &result
        {
            let dispatch = self.enter(false)?;
            let (admission_id, run_id, options) = (admission_id.clone(), run_id.clone(), self.options.clone());
            spawn(async move {
                let execute = async |run_id: &str| {
                    let wanted = match &options.should_dispatch {
                        Some(should_dispatch) => should_dispatch(run_id.to_owned()).await?,
                        None => true,
                    };
                    if wanted {
                        (options.execute)(run_id.to_owned(), execution_authority).await?;
                    }
                    Ok(())
                };
                let executed =
                    execute_accepted_submission(&*options.service, &admission_id, &run_id, authority, execute).await;
                if executed.is_err() {
                    (options.execution_failed)(&run_id);
                }
                drop(dispatch);
            });
        }
        Ok(result)
    }
}
