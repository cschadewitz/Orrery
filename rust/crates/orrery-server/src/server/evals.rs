//! The daemon's experiments (#2474): the `evals` part of `startDaemon`.

use std::rc::Rc;

use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::local_principal;
use orrery_auth::{Authorizer, DaemonAuthOptions};
use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_control::evals::access::CurrentPrincipal;
use orrery_control::evals::{EvalSuitesService, EvalsHost, EvalsService, EvalsSource};
use orrery_control::maintenance::Maintenance;
use orrery_core::features::feature_enabled;
use orrery_model::EVALS_FLAG;

use crate::methods::{EvalsMethods, MethodSources};

/// Gives `sources` the experiments over `source`, while the `evals` flag is on. Without `control`
/// (`--read-only`) they can be read, and none is run.
pub(super) fn mount(
    source: Option<EvalsSource>,
    sources: &mut MethodSources,
    auth: &DaemonAuthOptions,
    authorizer: &Rc<Authorizer>,
    maintenance: &Maintenance,
) {
    let Some(source) = source.filter(|_| feature_enabled(EVALS_FLAG)) else {
        return;
    };
    let current = current_principal(auth.clone());
    let ownership = authorizer.runs.ownership.clone();
    let maintenance = maintenance.clone();
    let host = EvalsHost {
        writable: sources.control.is_some(),
        current: current.clone(),
        attribute_run: Rc::new(move |run_id, principal_id| {
            Box::pin(attribute_run(ownership.clone(), run_id, principal_id))
        }),
        admission_closed: Rc::new(move || maintenance.admission_closed()),
    };
    let service = EvalsService::new(source.clone(), host);
    let config = sources.config.clone();
    let suites = config.map(|config| EvalSuitesService::new(&source, service.clone(), config));
    sources.evals = Some(EvalsMethods {
        service,
        suites,
        current,
    });
}

/// The principal an actor's credential gives now, or nothing once it has ended.
fn current_principal(auth: DaemonAuthOptions) -> CurrentPrincipal {
    let local = local_principal();
    Rc::new(move |actor| {
        let Some(token) = auth.token() else {
            return Some(local.clone()).filter(|local| actor.principal_id == local.id);
        };
        let latest = token.credentials.current(actor.credential_id.as_deref()?).ok()?;
        Some(latest).filter(|latest| latest.id == actor.principal_id)
    })
}

async fn attribute_run(ownership: OwnershipStore, run_id: String, principal_id: String) -> Result<()> {
    ownership.record(&run_id, &principal_id)?;
    ownership.flush(&run_id).await?;
    if ownership.owner(&run_id)?.as_ref() == Some(&principal_id) {
        return Ok(());
    }
    let message = "run ownership could not be persisted; execution was not started";
    Err(OrreryError::new(ErrorCode::Internal, message))
}
