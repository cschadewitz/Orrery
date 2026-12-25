//! `operator.hostResources` in this server (#490): the readings of its own machine, for the caller as its
//! credential stands at each check.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::credentials::CredentialStore;
use orrery_auth::errors::{auth_forbidden, auth_invalid, auth_required};
use orrery_auth::method::Handler;
use orrery_auth::resources::RunAccessKind;
use orrery_auth::{Authorizer, DaemonAuthOptions, Principal, principal_of};
use orrery_base::Result;
use orrery_dashboard::operator_host_resources::{
    HostResourceReadAccess, HostResourceReadModel, HostResourceReadSource, OperatorTarget,
};
use orrery_js::json::to_value;

use crate::methods::MethodSources;

/// `None` without a source, an identity and token authentication.
pub(super) fn mount(
    source: Option<Rc<dyn HostResourceReadSource>>,
    sources: &MethodSources,
    auth: &DaemonAuthOptions,
    authorizer: &Rc<Authorizer>,
) -> Option<Handler> {
    let (source, identity, token) = (source?, sources.identity.as_ref()?, auth.token()?);
    let target = OperatorTarget {
        workspace_id: identity.workspace_id.clone(),
        instance_id: identity.instance_id.clone(),
    };
    let model = Rc::new(HostResourceReadModel::new(target, source));
    let (credentials, authorizer) = (token.credentials.clone(), authorizer.clone());
    Some(Rc::new(move |params, invocation| {
        let model = model.clone();
        let bound = principal_of(&invocation).map(|bound| bound.principal.clone());
        let (credentials, authorizer) = (credentials.clone(), authorizer.clone());
        Box::pin(async move {
            let bound = bound.ok_or_else(auth_required)?;
            let credential_id = bound
                .credential_id
                .filter(|id| !id.is_empty())
                .ok_or_else(auth_required)?;
            let access = Rc::new(Access {
                principal_id: bound.id,
                credential_id,
                credentials,
                authorizer,
            });
            let published = model.read(params, access).await?;
            invocation.publication().check_before(published.fence);
            Ok(to_value(&published.result))
        })
    }))
}

struct Access {
    principal_id: String,
    credential_id: String,
    credentials: Rc<CredentialStore>,
    authorizer: Rc<Authorizer>,
}

#[async_trait(?Send)]
impl HostResourceReadAccess for Access {
    fn current(&self) -> Result<Rc<Principal>> {
        let latest = self
            .credentials
            .current(&self.credential_id)
            .map_err(|_| auth_invalid())?;
        if latest.id != self.principal_id || latest.credential_id.as_ref() != Some(&self.credential_id) {
            return Err(auth_forbidden());
        }
        Ok(Rc::new(latest))
    }

    async fn allows_run(&self, principal: &Principal, run_id: &str) -> Result<bool> {
        self.authorizer.runs.allows(principal, run_id, RunAccessKind::Act).await
    }
}
