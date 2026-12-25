//! Authenticated revision authority, from packages/daemon/src/revision-input.ts. The transport checks
//! both mutation grants before it says what is wrong with a call's params.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::revision::input::{RevisionAccess, RevisionGrants, ScopedRevisions};
use orrery_auth::errors::{auth_forbidden, run_not_found};
use orrery_auth::guard::Authorizer;
use orrery_auth::principal::{Permission, Principal, holds};
use orrery_auth::resources::RunAccessKind;
use orrery_base::{Json, Result};
use orrery_model::MutationActor;
use orrery_model::admission_retry::RetryAuthority;

use crate::principals::{LivePrincipal, actor_of};

pub struct PrincipalRevisionAccess {
    pub workspace_id: String,
    pub principal_id: String,
    pub current_principal: LivePrincipal,
    pub authorizer: Rc<Authorizer>,
}

fn may_mutate(principal: &Principal) -> bool {
    holds(principal, Permission::InputsAnswer) && holds(principal, Permission::RunsControl)
}

impl PrincipalRevisionAccess {
    async fn principal(&self) -> Result<Principal> {
        let current = (self.current_principal)().await?;
        if current.id != self.principal_id {
            return Err(auth_forbidden());
        }
        Ok(current)
    }

    async fn check_run(&self, current: &Principal, run_id: &str) -> Result<()> {
        if !self.authorizer.runs.allows(current, run_id, RunAccessKind::Act).await? {
            return Err(run_not_found(run_id));
        }
        Ok(())
    }
}

#[async_trait(?Send)]
impl RevisionAccess for PrincipalRevisionAccess {
    fn principal_id(&self) -> &str {
        &self.principal_id
    }

    fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    async fn actor(&self) -> Result<MutationActor> {
        Ok(actor_of(&self.principal().await?))
    }

    async fn read(&self, run_id: &str) -> Result<RevisionGrants> {
        let current = self.principal().await?;
        if !holds(&current, Permission::RunsRead) {
            return Err(auth_forbidden());
        }
        self.check_run(&current, run_id).await?;
        let mutate = may_mutate(&current);
        Ok(RevisionGrants {
            content: mutate,
            mutate,
        })
    }

    async fn mutate(&self, run_id: &str) -> Result<()> {
        let current = self.principal().await?;
        if !may_mutate(&current) {
            return Err(auth_forbidden());
        }
        self.check_run(&current, run_id).await
    }
}

/// The revision service for one authenticated caller, with that caller.
#[derive(Clone)]
pub struct RevisionInputs {
    pub service: ScopedRevisions,
    pub access: Rc<dyn RevisionAccess>,
}

/// The authority of a revision command, whose `target` names the run.
pub struct RevisionAuthority(pub Rc<dyn RevisionAccess>);

#[async_trait(?Send)]
impl RetryAuthority for RevisionAuthority {
    fn principal_id(&self) -> &str {
        self.0.principal_id()
    }

    fn workspace_id(&self) -> &str {
        self.0.workspace_id()
    }

    async fn authorize(&self, command: &Json) -> Result<()> {
        // A command that names no run is refused as one the caller may not touch.
        let run_id = command.pointer("/target/runId").and_then(Json::as_str);
        self.0.mutate(run_id.ok_or_else(auth_forbidden)?).await
    }
}
