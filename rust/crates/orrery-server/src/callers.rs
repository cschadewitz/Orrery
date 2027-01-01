//! What an authenticated caller may do as its credential stands now: the authorities `startDaemon` of
//! packages/daemon/src/server.ts binds for admissions, submissions, keyed commands and continuations.
//!
//! With token authentication only. Nothing about a credential is cached: every check looks it up
//! again, so one revoked or narrowed while a call waits changes what the rest of the call may do.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::continuation_admission::ContinuationEntry;
use orrery_auth::credentials::CredentialStore;
use orrery_auth::errors::{auth_forbidden, auth_invalid, auth_required};
use orrery_auth::method::WriteCheck;
use orrery_auth::principal::{MobilePermission, holds_mobile};
use orrery_auth::resources::RunAccessKind;
use orrery_auth::{Authorizer, MethodContext, Permission, Principal, holds, principal_of};
use orrery_base::{Json, LocalBoxFuture, Result};
use orrery_control::admission_retry::{AdmissionAuthorities, CredentialAuthorities, PrincipalAdmissionAuthority};
use orrery_control::continuation_admission::ContinuationAccess;
use orrery_control::principals::LivePrincipal;
use orrery_control::request_submission::PrincipalSubmissionAuthority;
use orrery_dashboard::devices_model::{DeviceAdminAuthority, DevicePairingAuthority};
use orrery_model::MutationActor;
use orrery_model::admission_retry::RetryAuthority;
use orrery_model::submission::SubmissionAuthority;
use orrery_protocol::AdmissionExecutionView;

/// How a run that was admitted is driven (`runs.get`'s `admissionExecution`), or `None` for a run that
/// was not.
pub type AdmissionExecutionSource =
    Rc<dyn Fn(String) -> LocalBoxFuture<'static, Result<Option<AdmissionExecutionView>>>>;

/// The daemon's credentials, with what decides over its runs.
pub struct Callers {
    pub credentials: Rc<CredentialStore>,
    pub authorizer: Rc<Authorizer>,
}

/// The principal and credential a call was authenticated with.
pub(crate) struct Bound {
    pub principal_id: String,
    pub credential_id: String,
}

impl Bound {
    pub fn of(call: &MethodContext) -> Result<Bound> {
        let principal = &principal_of(call).ok_or_else(auth_required)?.principal;
        Ok(Bound {
            principal_id: principal.id.clone(),
            credential_id: credential_of(principal)?,
        })
    }
}

fn credential_of(principal: &Principal) -> Result<String> {
    let id = principal.credential_id.as_ref().filter(|id| !id.is_empty());
    id.cloned().ok_or_else(auth_required)
}

impl Callers {
    pub fn current(&self, credential_id: &str) -> Result<Principal> {
        self.credentials.current(credential_id).map_err(|_| auth_invalid())
    }

    fn live(self: &Rc<Self>, credential_id: &str) -> LivePrincipal {
        let (callers, id) = (self.clone(), credential_id.to_owned());
        Rc::new(move || {
            let current = callers.current(&id);
            Box::pin(async move { current })
        })
    }

    /// The caller of a `devices.*` method and a recheck of it, each as the credential stands then: a
    /// credential revoked or narrowed while a call waited for the registry lock changes nothing.
    fn device_caller(
        self: &Rc<Self>,
        call: &MethodContext,
        may: impl Fn(&Principal) -> bool + 'static,
    ) -> Result<(Principal, WriteCheck)> {
        let bound = Bound::of(call)?;
        let callers = self.clone();
        let latest = move || {
            let latest = callers.current(&bound.credential_id)?;
            if latest.id != bound.principal_id || !may(&latest) {
                return Err(auth_forbidden());
            }
            Ok(latest)
        };
        Ok((latest()?, Rc::new(move || latest().map(drop))))
    }

    /// The owner's side of device pairing, under `devices.manage`.
    pub fn device_admin(self: &Rc<Self>, call: &MethodContext) -> Result<DeviceAdminAuthority> {
        let (principal, recheck) = self.device_caller(call, |principal| holds(principal, Permission::DevicesManage))?;
        Ok(DeviceAdminAuthority {
            principal_id: principal.id,
            credential_id: principal.credential_id,
            recheck,
        })
    }

    /// The phone's side of device pairing, under its pairing credential.
    pub fn device_pairing(self: &Rc<Self>, call: &MethodContext) -> Result<DevicePairingAuthority> {
        let (principal, recheck) =
            self.device_caller(call, |principal| holds_mobile(principal, MobilePermission::Pair))?;
        Ok(DevicePairingAuthority {
            credential_id: credential_of(&principal)?,
            recheck,
        })
    }

    /// The view of `source`, for a caller that may read the run before it is read and still after.
    pub async fn admission_execution(
        &self,
        source: &AdmissionExecutionSource,
        call: &MethodContext,
        run_id: &str,
    ) -> Result<Option<AdmissionExecutionView>> {
        let bound = Bound::of(call)?;
        let check = async || {
            let current = self.current(&bound.credential_id)?;
            if current.id != bound.principal_id || !holds(&current, Permission::RunsRead) {
                return Err(auth_forbidden());
            }
            let runs = &self.authorizer.runs;
            if !runs.allows(&current, run_id, RunAccessKind::Act).await? {
                return Err(auth_forbidden());
            }
            Ok(())
        };
        check().await?;
        let view = source(run_id.to_owned()).await?;
        check().await?;
        Ok(view)
    }
}

/// The callers of a daemon whose workspace admits runs.
#[derive(Clone)]
pub struct WorkspaceCallers {
    pub callers: Rc<Callers>,
    pub workspace_id: String,
}

impl WorkspaceCallers {
    /// `ctx.requestSubmissionAuthority`: the actor is the one the guard bound for a mutation.
    pub fn submission(&self, call: &MethodContext) -> Result<Rc<dyn SubmissionAuthority>> {
        let bound = principal_of(call).ok_or_else(auth_required)?;
        let actor = call.mutation_actor.clone().ok_or_else(auth_required)?;
        let credential_id = credential_of(&bound.principal)?;
        Ok(Rc::new(PrincipalSubmissionAuthority {
            workspace_id: self.workspace_id.clone(),
            principal: self.callers.live(&credential_id),
            authorizer: self.callers.authorizer.clone(),
            actor,
        }))
    }

    /// `ctx.admissionAuthorities`. A read has no mutation actor, so the verified one is made from the
    /// authenticated call.
    pub fn admission(&self, call: &MethodContext) -> Result<Rc<dyn AdmissionAuthorities>> {
        let bound = Bound::of(call)?;
        let direct = PrincipalAdmissionAuthority {
            workspace_id: self.workspace_id.clone(),
            principal: self.callers.live(&bound.credential_id),
            authorizer: self.callers.authorizer.clone(),
            actor: MutationActor {
                principal_id: bound.principal_id,
                credential_id: Some(bound.credential_id),
                via: None,
            },
        };
        Ok(Rc::new(CredentialAuthorities {
            direct,
            execution: call.execution_resume_authority.clone(),
        }))
    }

    /// `ctx.operatorCommandAuthority`: over the run a command names, with a permission.
    pub fn command(&self, call: &MethodContext, permission: Permission) -> Result<Rc<dyn RetryAuthority>> {
        Ok(Rc::new(CommandCaller {
            bound: Bound::of(call)?,
            workspace: self.clone(),
            permission,
        }))
    }

    /// `ctx.continuationAccess`.
    pub fn continuation(&self, call: &MethodContext) -> Result<ContinuationAccess> {
        Ok(ContinuationAccess {
            current: self.callers.live(&Bound::of(call)?.credential_id),
            workspace_id: self.workspace_id.clone(),
            authorizer: self.callers.authorizer.clone(),
            execution_authority: call.execution_resume_authority.clone(),
        })
    }
}

impl WorkspaceCallers {
    /// The access that a continuation goes on with after a restart: the sealed credential's own, as it
    /// stands now, and never the process owner's. `None` leaves the continuation where it is.
    pub async fn recovering(&self, entry: &ContinuationEntry) -> Result<Option<ContinuationAccess>> {
        let credential_id = entry.actor.as_ref().and_then(|actor| actor.credential_id.clone());
        let Some(credential_id) = credential_id.filter(|id| !id.is_empty() && entry.workspace_id == self.workspace_id)
        else {
            return Ok(None);
        };
        let Ok(principal) = self.callers.current(&credential_id) else {
            return Ok(None);
        };
        if principal.id != entry.principal_id
            || !holds(&principal, Permission::RunsControl)
            || (entry.command.decision.is_some() && !holds(&principal, Permission::InputsAnswer))
        {
            return Ok(None);
        }
        let authorizer = &self.callers.authorizer;
        let runs = &authorizer.runs;
        if !runs
            .allows(&principal, &entry.receipt.run_id, RunAccessKind::Act)
            .await?
        {
            return Ok(None);
        }
        let (live, principal_id) = (self.callers.live(&credential_id), entry.principal_id.clone());
        Ok(Some(ContinuationAccess {
            current: Rc::new(move || {
                let (current, principal_id) = (live(), principal_id.clone());
                Box::pin(async move { current.await.and_then(|now| same_principal(now, &principal_id)) })
            }),
            workspace_id: self.workspace_id.clone(),
            execution_authority: Some(authorizer.execution_resume_authority(&principal)),
            authorizer: authorizer.clone(),
        }))
    }
}

fn same_principal(principal: Principal, id: &str) -> Result<Principal> {
    if principal.id == id {
        Ok(principal)
    } else {
        Err(auth_invalid())
    }
}

/// The caller of a keyed command.
struct CommandCaller {
    bound: Bound,
    workspace: WorkspaceCallers,
    permission: Permission,
}

#[async_trait(?Send)]
impl RetryAuthority for CommandCaller {
    fn principal_id(&self) -> &str {
        &self.bound.principal_id
    }

    fn workspace_id(&self) -> &str {
        &self.workspace.workspace_id
    }

    async fn authorize(&self, command: &Json) -> Result<()> {
        let callers = &self.workspace.callers;
        let current = callers.current(&self.bound.credential_id)?;
        let run_id = command.get("runId").and_then(Json::as_str);
        let allowed = match run_id {
            Some(run_id) if current.id == self.bound.principal_id && holds(&current, self.permission) => {
                let runs = &callers.authorizer.runs;
                runs.allows(&current, run_id, RunAccessKind::Act).await?
            }
            _ => false,
        };
        if allowed { Ok(()) } else { Err(auth_forbidden()) }
    }
}
