//! What takes up accepted continuations again: `recoverContinuations` of `startDaemon` in
//! packages/daemon/src/server.ts.

use std::rc::Rc;

use orrery_admission::continuation_admission::ContinuationEntry;
use orrery_auth::errors::auth_invalid;
use orrery_auth::resources::RunAccessKind;
use orrery_auth::{Permission, holds};
use orrery_base::{Result, finish};
use orrery_control::continuation_admission::{ContinuationAccess, ContinuationAdmissionModel};
use orrery_control::maintenance::Maintenance;

use crate::callers::WorkspaceCallers;
use crate::methods::MethodSources;

#[derive(Clone)]
pub struct ContinuationRecovery {
    model: Rc<ContinuationAdmissionModel>,
    callers: WorkspaceCallers,
    maintenance: Maintenance,
}

impl ContinuationRecovery {
    pub(super) fn of(sources: &MethodSources, maintenance: &Maintenance) -> Option<Self> {
        let (model, callers) = sources.continuations()?;
        Some(ContinuationRecovery {
            model: model.clone(),
            callers,
            maintenance: maintenance.clone(),
        })
    }

    /// One pass over the accepted continuations. It goes on when its caller stops waiting.
    pub async fn run(&self) -> Result<()> {
        // Existing continuations may drain; the full idle fence still refuses timer entry.
        if self.maintenance.existing_work_closed()? {
            return Ok(());
        }
        let (model, callers) = (self.model.clone(), self.callers.clone());
        finish(async move {
            model
                .recover_batch(async |entry| access_for(&callers, entry).await)
                .await
        })
        .await
    }
}

/// The original credential's access, while it may still do what the continuation asked for.
async fn access_for(workspace: &WorkspaceCallers, entry: ContinuationEntry) -> Result<Option<ContinuationAccess>> {
    let credential_id = entry.actor.and_then(|actor| actor.credential_id);
    let Some(credential_id) = credential_id.filter(|id| !id.is_empty()) else {
        return Ok(None);
    };
    let callers = &workspace.callers;
    if entry.workspace_id != workspace.workspace_id {
        return Ok(None);
    }
    let Ok(principal) = callers.current(&credential_id) else {
        return Ok(None);
    };
    let decides = entry.command.decision.is_some();
    if principal.id != entry.principal_id
        || !holds(&principal, Permission::RunsControl)
        || (decides && !holds(&principal, Permission::InputsAnswer))
    {
        return Ok(None);
    }
    let run_id = &entry.receipt.run_id;
    let authorizer = &callers.authorizer;
    if !authorizer.runs.allows(&principal, run_id, RunAccessKind::Act).await? {
        return Ok(None);
    }
    let (own, principal_id) = (callers.clone(), entry.principal_id);
    Ok(Some(ContinuationAccess {
        workspace_id: entry.workspace_id,
        authorizer: authorizer.clone(),
        execution_authority: Some(authorizer.execution_resume_authority(&principal)),
        current: Rc::new(move || {
            let current = own.current(&credential_id).and_then(|principal| {
                if principal.id == principal_id {
                    Ok(principal)
                } else {
                    Err(auth_invalid())
                }
            });
            Box::pin(async move { current })
        }),
    }))
}
