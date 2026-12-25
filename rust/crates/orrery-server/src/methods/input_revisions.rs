//! What a verified caller may know of the corrections that its open questions can be sent back with:
//! `inputRevisionRestrictions` of daemon/src/server.ts. It installs `revisionActionId`, the option that
//! `inputs.answer` cannot take, and leaves out each question of a run the caller could not act on.

use std::rc::Rc;

use indexmap::IndexMap;
use orrery_auth::credentials::CredentialStore;
use orrery_auth::errors::{auth_forbidden, auth_invalid, auth_required};
use orrery_auth::principal::{PermissionSet, ResourceScope};
use orrery_auth::resources::RunAccessKind;
use orrery_auth::{Authorizer, MethodContext, Permission, Principal, holds, principal_of};
use orrery_base::Result;
use orrery_protocol::generated::inputs::OpenInputView;
use orrery_reads::read_model::ReadModel;

pub struct InputRevisions {
    pub credentials: Rc<CredentialStore>,
    pub authorizer: Rc<Authorizer>,
    pub reads: Rc<ReadModel>,
}

/// The questions that are left, and the check their answer must still pass once it is complete.
pub struct Restricted<'a> {
    pub inputs: Vec<OpenInputView>,
    pub check: Check<'a>,
}

/// The authority and the visible runs that an answer was built on.
pub struct Check<'a> {
    own: &'a InputRevisions,
    bound: Principal,
    credential_id: String,
    original: (PermissionSet, ResourceScope),
    visible: IndexMap<String, bool>,
}

impl InputRevisions {
    pub async fn restrict(
        &self,
        ctx: &MethodContext,
        inputs: Vec<OpenInputView>,
        revision_run_ids: &[String],
    ) -> Result<Restricted<'_>> {
        let bound = &principal_of(ctx).ok_or_else(auth_required)?.principal;
        let credential_id = bound.credential_id.as_ref().ok_or_else(auth_required)?;
        let original = self.principal(bound, credential_id)?;
        let mut check = Check {
            own: self,
            bound: bound.clone(),
            credential_id: credential_id.clone(),
            original: (original.permissions, original.scope),
            visible: IndexMap::new(),
        };
        let runs = inputs.iter().map(|input| &input.run_id).chain(revision_run_ids);
        for run_id in runs {
            if !check.visible.contains_key(run_id) {
                let visible = check.allows(run_id).await?;
                check.visible.insert(run_id.clone(), visible);
            }
        }
        let mut projected = Vec::new();
        for mut input in inputs {
            // Filter before any private pin lookup. An authorization change during this or a
            // later boundary/discovery read refuses the complete result, including metadata.
            if !check.visible[&input.run_id] {
                continue;
            }
            check.same_authority()?;
            if !check.allows(&input.run_id).await? {
                return Err(auth_forbidden());
            }
            input.revision_action_id = self.reads.input_revision_action_id(&input).await?;
            projected.push(input);
        }
        check.recheck().await?;
        Ok(Restricted {
            inputs: projected,
            check,
        })
    }

    /// The caller as its credential says it is now, when it may still read runs.
    fn principal(&self, bound: &Principal, credential_id: &str) -> Result<Principal> {
        let current = self.credentials.current(credential_id).map_err(|_| auth_invalid())?;
        if current.id != bound.id
            || current.credential_id.as_deref() != Some(credential_id)
            || !holds(&current, Permission::RunsRead)
        {
            return Err(auth_forbidden());
        }
        Ok(current)
    }
}

impl Check<'_> {
    fn principal(&self) -> Result<Principal> {
        self.own.principal(&self.bound, &self.credential_id)
    }

    fn same_authority(&self) -> Result<()> {
        let current = self.principal()?;
        if (&current.permissions, &current.scope) == (&self.original.0, &self.original.1) {
            Ok(())
        } else {
            Err(auth_forbidden())
        }
    }

    /// Whether the caller could act on this run: what a borrowed audience alone never gives.
    async fn allows(&self, run_id: &str) -> Result<bool> {
        let principal = self.principal()?;
        self.own
            .authorizer
            .runs
            .allows(&principal, run_id, RunAccessKind::Act)
            .await
    }

    /// Refuses the whole answer when the caller's authority, or what it may see, is not what it was.
    pub async fn recheck(&self) -> Result<()> {
        self.same_authority()?;
        for (run_id, visible) in &self.visible {
            if self.allows(run_id).await? != *visible {
                return Err(auth_forbidden());
            }
        }
        self.same_authority()
    }
}
