//! The caller of an admission, looked up again at each step, and who owns the run it makes.

use std::rc::Rc;

use orrery_auth::errors::auth_forbidden;
use orrery_auth::guard::Authorizer;
use orrery_auth::principal::Principal;
use orrery_base::{ErrorCode, LocalBoxFuture, OrreryError, Result};
use orrery_model::MutationActor;

/// Looks the verified principal up now: a credential that was revoked or changed since is checked
/// on every call.
pub type LivePrincipal = Rc<dyn Fn() -> LocalBoxFuture<'static, Result<Principal>>>;

pub(crate) fn actor_of(principal: &Principal) -> MutationActor {
    MutationActor {
        principal_id: principal.id.clone(),
        credential_id: principal.credential_id.clone().filter(|id| !id.is_empty()),
        via: None,
    }
}

/// Write down that `principal` owns the run its admission made. Fails with `unstored` when it is
/// not on disk afterwards.
pub(crate) async fn attribute_admitted(
    authorizer: &Authorizer,
    run_id: &str,
    principal: &Principal,
    unstored: &str,
) -> Result<()> {
    let ownership = &authorizer.runs.ownership;
    let owned_by_another =
        |owner: Option<String>| owner.is_some_and(|owner| !owner.is_empty() && owner != principal.id);
    if owned_by_another(ownership.owner(run_id)?) {
        return Err(auth_forbidden());
    }
    // Attribution belongs only to the write path. Reading a receipt verifies the ownership that is
    // on disk instead.
    authorizer.attribute_run(run_id, principal)?;
    ownership.flush(run_id).await?;
    if ownership.owner(run_id)?.as_deref() != Some(&principal.id) {
        return Err(OrreryError::new(ErrorCode::StoreWrite, unstored));
    }
    Ok(())
}
