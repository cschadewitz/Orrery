//! `secrets.list` and `secrets.check` (#336), answered for the caller's current principal, which the
//! server resolves and never the table.

use std::rc::Rc;

use orrery_auth::{MethodContext, MethodTable, Permission, Principal};
use orrery_base::Result;
use orrery_config::SecretsReadModel;
use orrery_protocol::generated::secrets::{SECRETS_CHECK_PARAMS_SCHEMA, SECRETS_LIST_PARAMS_SCHEMA};
use orrery_protocol::{SecretsCheckParams, SecretsListParams};

use super::row;

/// The caller as it is now, when it still holds the permission: a credential is read again at each
/// call, so a revoked or narrowed grant stops showing what it no longer covers.
pub type CurrentPrincipal = Rc<dyn Fn(&MethodContext, Permission) -> Result<Principal>>;

#[derive(Clone)]
pub struct SecretsRead {
    pub model: Rc<SecretsReadModel>,
    pub current: CurrentPrincipal,
}

impl SecretsRead {
    fn caller(&self, ctx: &MethodContext) -> Result<Principal> {
        (self.current)(ctx, Permission::SecretsRead)
    }
}

pub fn add(table: &mut MethodTable, secrets: &SecretsRead) {
    row!(
        table,
        with & SECRETS_LIST_PARAMS_SCHEMA,
        secrets,
        "secrets.list",
        |secrets, SecretsListParams {}, ctx| secrets.model.list(&secrets.caller(&ctx)?)
    );
    row!(
        table,
        with & SECRETS_CHECK_PARAMS_SCHEMA,
        secrets,
        "secrets.check",
        |secrets, SecretsCheckParams { id }, ctx| secrets.model.check(&secrets.caller(&ctx)?, &id).await
    );
}
