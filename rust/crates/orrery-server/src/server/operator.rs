//! How an operator command calls the daemon's own methods for its caller (`ctx.operatorMutations` of
//! packages/daemon/src/server.ts).

use std::cell::OnceCell;
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use orrery_auth::audit::AuditTransport;
use orrery_auth::errors::{auth_forbidden, auth_required};
use orrery_auth::guard::RequestMeta;
use orrery_auth::principal::PermissionSet;
use orrery_auth::{MethodContext, MethodTable, Principal, bind_principal, principal_of};
use orrery_base::{ErrorCode, Json, OrreryError, Result};
use orrery_control::operator_mutations::OperatorMutationComposition;

use crate::callers::Callers;

/// The guarded table, bound once it exists.
#[derive(Clone, Default)]
pub(super) struct LateTable(Rc<OnceCell<Weak<MethodTable>>>);

impl LateTable {
    pub(super) fn bind(&self, table: &Rc<MethodTable>) {
        let _ = self.0.set(Rc::downgrade(table));
    }

    pub(super) fn get(&self) -> Option<Rc<MethodTable>> {
        self.0.get()?.upgrade()
    }
}

pub(super) struct Composition {
    pub(super) callers: Rc<Callers>,
    pub(super) table: LateTable,
}

impl Composition {
    /// The credential's current principal, never wider than the invocation was bound with: the
    /// coordinator's gateway binds a narrowed principal (#1881), which an operator method it calls
    /// (`operator.liveSession`, #1887) keeps. For every other caller the two hold the same grants.
    ///
    /// Refused (`AUTH_FORBIDDEN`) when anything the invocation was bound with has changed since: the
    /// principal, the credential, the resource scope or the permissions. Both the operator method's own
    /// checks (`current`) and the guarded run method it dispatches to (`invoke_legacy`) ask this, so a
    /// grant changed during an asynchronous step in between (the live-session read before a steer,
    /// #1887) is refused before dispatch, and the guarded call runs with the bound scope and
    /// permissions, never the credential's newer ones.
    fn refreshed(&self, invocation: &MethodContext) -> Result<(Principal, RequestMeta)> {
        let binding = principal_of(invocation).ok_or_else(auth_required)?;
        let bound = &binding.principal;
        let id = bound.credential_id.as_deref().filter(|id| !id.is_empty());
        let latest = self.callers.current(id.ok_or_else(auth_required)?)?;
        let (held, given) = (&latest.permissions, &bound.permissions);
        let kept: PermissionSet = held.intersection(given).copied().collect();
        // Only the gateway's binding may be narrower than the credential; any other must match it.
        let narrower = binding.meta.transport != AuditTransport::Coordinator && kept.len() != held.len();
        if latest.id != bound.id
            || latest.credential_id != bound.credential_id
            || latest.scope != bound.scope
            || kept != *given
            || narrower
        {
            return Err(auth_forbidden());
        }
        let principal = Principal {
            permissions: kept,
            ..latest
        };
        Ok((principal, binding.meta.clone()))
    }

    fn check(&self, principal: &Principal, method: &str, exists: bool, meta: &RequestMeta) -> Result<()> {
        self.callers.authorizer.check_operation(principal, method, exists, meta)
    }
}

#[async_trait(?Send)]
impl OperatorMutationComposition for Composition {
    async fn current(&self, invocation: &MethodContext, method: &str) -> Result<MethodContext> {
        let (principal, meta) = self.refreshed(invocation)?;
        self.check(&principal, method, true, &meta)?;
        Ok(bind_principal(invocation, principal, meta))
    }

    async fn invoke_legacy(&self, name: &str, params: Json, invocation: MethodContext) -> Result<Json> {
        let (principal, meta) = self.refreshed(&invocation)?;
        let table = self.table.get();
        let method = table.as_ref().and_then(|table| table.get(name));
        self.check(&principal, name, method.is_some(), &meta)?;
        let Some(method) = method else {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "Operator action is unavailable",
            ));
        };
        let params = method.params.parse(&params)?;
        (method.handle)(params, bind_principal(&invocation, principal, meta)).await
    }
}
