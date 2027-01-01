//! The authority one call's handler may ask for again at its effect: each check rereads the caller's
//! credential, so a revocation or a narrower grant made while the call was under way still counts.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::Result;

use super::{Authorizer, CurrentPrincipal};
use crate::errors::{auth_forbidden, auth_required, input_not_found, run_not_found, workflow_not_found};
use crate::method::{ConfigurationAccess, ConfigurationAuthority, IdCheck};
use crate::principal::{Permission, Principal, holds, workflow_allowed};
use crate::resources::RunAccessKind;
use orrery_model::MutationActor;
use orrery_run::live_input::{
    ExecutionResumeAuthority, ExecutionResumeOrigin, LiveAnswerAuthority, LiveDecisionTarget,
};

/// The caller as its credential stands now, when it is still the same credential of the same principal.
fn still(current: Option<&CurrentPrincipal>, principal: &Principal) -> Result<Principal> {
    let now = current.ok_or_else(auth_required)?(principal)?;
    if now.id != principal.id || now.credential_id != principal.credential_id {
        return Err(auth_forbidden());
    }
    Ok(now)
}

fn permit(allowed: bool) -> Result<()> {
    if allowed { Ok(()) } else { Err(auth_forbidden()) }
}

struct ResumeAuthority {
    authorizer: Rc<Authorizer>,
    principal: Principal,
    actor: MutationActor,
}

#[async_trait(?Send)]
impl ExecutionResumeAuthority for ResumeAuthority {
    fn actor(&self) -> &MutationActor {
        &self.actor
    }

    async fn authorize(&self, origin: &ExecutionResumeOrigin) -> Result<()> {
        let current = still(self.authorizer.current_principal.as_ref(), &self.principal)?;
        permit(
            current.id == origin.actor.principal_id
                && holds(&current, Permission::RunsControl)
                && holds(&current, Permission::RunsStart)
                && (!origin.request || holds(&current, Permission::PlanWrite))
                && workflow_allowed(&current.scope, &origin.workflow_id),
        )?;
        if !self
            .authorizer
            .runs
            .allows(&current, &origin.root_id, RunAccessKind::Act)
            .await?
        {
            return Err(run_not_found(&origin.root_id));
        }
        Ok(())
    }
}

struct AnswerAuthority {
    authorizer: Rc<Authorizer>,
    principal: Principal,
    actor: MutationActor,
}

#[async_trait(?Send)]
impl LiveAnswerAuthority for AnswerAuthority {
    fn actor(&self) -> &MutationActor {
        &self.actor
    }

    async fn authorize(&self, target: &LiveDecisionTarget, standing: bool) -> Result<()> {
        let current = still(self.authorizer.current_principal.as_ref(), &self.principal)?;
        permit(
            holds(&current, Permission::InputsAnswer) && (!standing || holds(&current, Permission::PermissionsGrant)),
        )?;
        if !self
            .authorizer
            .runs
            .allows(&current, &target.run_id, RunAccessKind::Act)
            .await?
        {
            return Err(input_not_found(&target.request_id, Some(&target.run_id)));
        }
        Ok(())
    }
}

impl Authorizer {
    /// Same credential-pinned authority for transport calls and trusted durable recovery.
    pub fn execution_resume_authority(self: &Rc<Self>, principal: &Principal) -> Rc<dyn ExecutionResumeAuthority> {
        Rc::new(ResumeAuthority {
            authorizer: self.clone(),
            principal: principal.clone(),
            actor: principal.actor(),
        })
    }

    pub(super) fn live_answer_authority(self: &Rc<Self>, principal: &Principal) -> Rc<dyn LiveAnswerAuthority> {
        Rc::new(AnswerAuthority {
            authorizer: self.clone(),
            principal: principal.clone(),
            actor: principal.actor(),
        })
    }

    pub(super) fn configuration_authority(&self, principal: &Principal) -> ConfigurationAuthority {
        let (current, principal) = (self.current_principal.clone(), principal.clone());
        Rc::new(move |access: ConfigurationAccess| {
            let checked = still(current.as_ref(), &principal).and_then(|current| {
                permit(
                    (!access.read || holds(&current, Permission::ConfigRead))
                        && (!access.write || holds(&current, Permission::ConfigWrite))
                        && (!access.grant || holds(&current, Permission::PermissionsGrant)),
                )
            });
            Box::pin(async move { checked })
        })
    }

    pub(super) fn dry_run_authority(&self, principal: &Principal) -> IdCheck {
        let (current, principal) = (self.current_principal.clone(), principal.clone());
        Rc::new(move |workflow_id: &str| {
            let checked = still(current.as_ref(), &principal).and_then(|current| {
                permit(
                    holds(&current, Permission::ConfigRead)
                        && holds(&current, Permission::ConfigWrite)
                        && holds(&current, Permission::RunsStart),
                )?;
                if !workflow_allowed(&current.scope, workflow_id) {
                    return Err(workflow_not_found(workflow_id));
                }
                Ok(())
            });
            Box::pin(async move { checked })
        })
    }

    pub(super) fn run_read_authority(self: &Rc<Self>, principal: &Principal) -> IdCheck {
        let (authorizer, principal) = (self.clone(), principal.clone());
        Rc::new(move |run_id: &str| {
            let (authorizer, principal, run_id) = (authorizer.clone(), principal.clone(), run_id.to_owned());
            Box::pin(async move {
                let current = still(authorizer.current_principal.as_ref(), &principal)?;
                if !authorizer.sees_run(&current, &run_id).await? {
                    return Err(run_not_found(&run_id));
                }
                Ok(())
            })
        })
    }
}
