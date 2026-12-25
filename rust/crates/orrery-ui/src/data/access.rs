//! Calling the daemon as the viewer, from inside the viewer's own call (#1968).
//!
//! A view's data is read through the same guarded method table every client call goes through,
//! with the caller's own principal: the operation check, the run and plan scopes and the list
//! filters are then exactly a direct call's, and nothing a spec says can widen them. This is the
//! small internal path beside the transports that makes that possible.
//!
//! Each read starts where a transport starts: the daemon's base context, bound to the principal.
//! Nothing the guard installed for the outer call (its list scope, its read scope) is carried
//! into the inner one; the guard installs its own again. The principal is not the one the outer
//! call was admitted with but that credential read again, so a credential revoked, expired or
//! narrowed while a view is being answered stops reading at the next binding.

use std::rc::Rc;

use orrery_auth::errors::{auth_forbidden, auth_required};
use orrery_auth::guard::{Authorizer, CurrentPrincipal, RequestMeta, bind_principal, principal_of};
use orrery_auth::method::{MethodContext, MethodTable};
use orrery_auth::principal::Principal;
use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Result};
use orrery_model::MutationActor;

use super::types::UiDataInvoke;

pub struct UiDataAccessOptions {
    /// The context the transports bind a principal to: the daemon's own, with no caller in it.
    pub base: MethodContext,
    /// The guarded table, read at each call: it is built after the method that holds this. The table
    /// holds that method, so this should hold the table weakly; `None` is a table that is gone, and
    /// answers no method.
    pub methods: Rc<dyn Fn() -> Option<Rc<MethodTable>>>,
    pub authorizer: Rc<Authorizer>,
    /// The principal's credential as it stands now. It fails when the credential is no longer valid.
    /// A daemon with no credentials (a loopback daemon without authentication) answers the principal
    /// it was given.
    pub current: CurrentPrincipal,
}

#[derive(Clone)]
pub struct UiDataAccess {
    options: Rc<UiDataAccessOptions>,
}

impl UiDataAccess {
    pub fn new(options: UiDataAccessOptions) -> Self {
        UiDataAccess {
            options: Rc::new(options),
        }
    }

    /// The viewer behind an invocation. Fails with `AUTH_REQUIRED` when it carries no principal.
    pub fn viewer(&self, invocation: &MethodContext) -> Result<UiDataViewer> {
        let bound = principal_of(invocation).ok_or_else(auth_required)?;
        Ok(UiDataViewer {
            options: self.options.clone(),
            admitted: bound.principal.clone(),
            meta: bound.meta.clone(),
        })
    }
}

/// One caller of `ui.data.query`, for the length of that call.
#[derive(Clone)]
pub struct UiDataViewer {
    options: Rc<UiDataAccessOptions>,
    admitted: Principal,
    meta: RequestMeta,
}

impl UiDataViewer {
    /// Who is looking: the owner a view must have, and the key of the rate limit.
    pub fn principal_id(&self) -> &str {
        &self.admitted.id
    }

    /// The same, as the view service takes its caller: from the credential, never from params.
    pub fn actor(&self) -> MutationActor {
        MutationActor {
            principal_id: self.admitted.id.clone(),
            credential_id: self.admitted.credential_id.clone().filter(|id| !id.is_empty()),
            via: None,
        }
    }

    fn latest(&self) -> Result<Principal> {
        let now = (self.options.current)(&self.admitted)?;
        // A credential id that came to name somebody else is not this caller any more.
        if now.id != self.admitted.id || now.credential_id != self.admitted.credential_id {
            return Err(auth_forbidden());
        }
        Ok(now)
    }

    /// Call a daemon method through the guarded table as this principal, as it stands now.
    pub async fn call(&self, name: &str, params: JsonObject) -> Result<Json> {
        let principal = self.latest()?;
        let method = (self.options.methods)().and_then(|table| table.get(name).cloned());
        // Refused and audited exactly as the transport refuses it, before the params are read.
        self.options
            .authorizer
            .check_operation(&principal, name, method.is_some(), &self.meta)?;
        // A method this daemon does not mount (no plan service, a read-only build): the binding is
        // unavailable, which is not the caller's doing.
        let Some(method) = method else {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                format!("This daemon does not answer {name}"),
            ));
        };
        let params = method.params.parse(&Json::Object(params))?;
        let ctx = bind_principal(&self.options.base, principal, self.meta.clone());
        (method.handle)(params, ctx).await
    }

    /// [`UiDataViewer::call`], as the resolvers take it.
    pub fn invoke(&self) -> UiDataInvoke {
        let viewer = Rc::new(self.clone());
        Rc::new(move |name, params| {
            let (viewer, name) = (viewer.clone(), name.to_owned());
            Box::pin(async move { viewer.call(&name, params).await })
        })
    }

    /// Whether this principal may call `method` at all, as the guard decides it. Reads nothing. Fails
    /// when the credential stopped being valid.
    pub fn permitted(&self, method: &str) -> Result<bool> {
        let principal = self.latest()?;
        Ok(!self
            .options
            .authorizer
            .permitted_methods(&principal, [method])
            .is_empty())
    }

    /// The caller's authority, read again: fails when the credential stopped being valid, names
    /// another principal, or may no longer call `method`.
    pub fn recheck(&self, method: &str) -> Result<()> {
        self.options
            .authorizer
            .check_operation(&self.latest()?, method, true, &self.meta)
    }
}
