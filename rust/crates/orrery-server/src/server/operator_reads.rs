//! The operator reads in the daemon: what `operator.*` answers from, and as whom.

use std::cell::OnceCell;
use std::rc::Rc;

use orrery_admission::configuration_generation::ConfigurationGenerations;
use orrery_auth::audit::AuditTransport;
use orrery_auth::errors::{auth_forbidden, auth_invalid, auth_required};
use orrery_auth::resources::RunAccessKind;
use orrery_auth::{Authorizer, DaemonAuthOptions, MethodContext, MethodTable, Principal, principal_of};
use orrery_base::{LocalBoxFuture, Result};
use orrery_core::features::feature_enabled;
use orrery_protocol::generated::config::ConfigGenerationStatus;
use orrery_protocol::generated::operator_reads::{OperatorDiscoveryProtocol, OperatorTarget};
use orrery_protocol::{HelloResultIdentity, PROTOCOL_VERSION};
use orrery_reads::operator_read_model::{ArtifactReads, OperatorCollections, OperatorReadModel, OperatorReadOptions};
use orrery_store::{EventStore, LeaseStore};
use orrery_sys::crypto::random_bytes;

use crate::methods::OperatorReads;

/// What the operator reads answer from. A method is mounted only when what it reads is here;
/// `operator.discover` and `operator.page` always are.
#[derive(Default)]
pub struct OperatorSources {
    pub events: Option<Rc<dyn EventStore>>,
    pub leases: Option<Rc<dyn LeaseStore>>,
    pub collections: OperatorCollections,
    pub generations: Option<Rc<ConfigurationGenerations>>,
    /// `operator.config`
    pub config_status: Option<Rc<dyn Fn() -> LocalBoxFuture<'static, Result<ConfigGenerationStatus>>>>,
    /// `operator.artifact`
    pub artifacts: Option<Rc<dyn ArtifactReads>>,
}

/// The guarded table's names, which are known only after the operator reads are in it.
pub type MethodNames = Rc<OnceCell<Vec<String>>>;

/// The operator reads, on a daemon with an identity and token authentication, and the cell that its
/// caller sets to the names of the finished table ([`name_methods`]).
///
/// `host_resources` is whether `operator.hostResources` is mounted. A host-only mount still needs
/// authenticated discovery; no unrelated run sources are implied.
pub fn operator_reads(
    sources: Option<OperatorSources>,
    host_resources: bool,
    auth: &DaemonAuthOptions,
    authorizer: &Rc<Authorizer>,
    identity: Option<&HelloResultIdentity>,
    orrery_version: &str,
) -> (Option<OperatorReads>, MethodNames) {
    let names = MethodNames::default();
    let host_only = sources.is_none();
    let sources = sources.or_else(|| host_resources.then(OperatorSources::default));
    let (Some(sources), Some(identity), Some(token)) = (sources, identity, auth.token()) else {
        return (None, names);
    };
    let methods = [
        ("operator.discover", true),
        ("operator.page", !host_only),
        ("operator.config", sources.config_status.is_some()),
        ("operator.artifact", sources.artifacts.is_some()),
    ];
    let methods = methods
        .into_iter()
        .filter(|(_, wired)| *wired)
        .map(|(name, _)| name)
        .collect();

    let credentials = token.credentials.clone();
    let allowed = authorizer.clone();
    let operations = {
        let (authorizer, names) = (authorizer.clone(), names.clone());
        move |principal: &Principal| {
            let names = names.get().map(Vec::as_slice).unwrap_or_default();
            let permitted = authorizer.permitted_methods(principal, names.iter().map(String::as_str));
            permitted.into_iter().map(str::to_owned).collect()
        }
    };
    let options = OperatorReadOptions {
        collections: sources.collections,
        generations: sources.generations,
        config_status: sources.config_status,
        artifacts: sources.artifacts,
        cursor_key: Some(random_bytes::<32>().to_vec()),
        coordinator_reads: feature_enabled("coordinator"),
        ..OperatorReadOptions::new(
            OperatorTarget {
                workspace_id: identity.workspace_id.clone(),
                instance_id: identity.instance_id.clone(),
            },
            orrery_version,
            OperatorDiscoveryProtocol {
                major: PROTOCOL_VERSION.major,
                minor: PROTOCOL_VERSION.minor,
            },
            // Each call replaces this with its own caller.
            Rc::new(|| Box::pin(async { Err(auth_required()) })),
            Rc::new(move |principal, run_id| {
                let (authorizer, principal, run_id) = (allowed.clone(), principal.clone(), run_id.to_owned());
                Box::pin(async move { authorizer.runs.allows(&principal, &run_id, RunAccessKind::Act).await })
            }),
            Rc::new(operations),
        )
    };
    let model = move |invocation: MethodContext| {
        let bound = principal_of(&invocation).ok_or_else(auth_required)?.principal.clone();
        let credential_id = bound.credential_id.ok_or_else(auth_required)?;
        let credentials = credentials.clone();
        OperatorReadModel::new(OperatorReadOptions {
            current: Rc::new(move || {
                let checked = credentials.current(&credential_id).map_err(|_| auth_invalid());
                let current = checked.and_then(|principal| {
                    if host_only && principal.id != bound.id {
                        return Err(auth_forbidden());
                    }
                    Ok(as_bound(principal, &invocation))
                });
                Box::pin(async move { current })
            }),
            ..options.clone()
        })
    };
    let reads = OperatorReads {
        methods,
        model: Rc::new(model),
    };
    (Some(reads), names)
}

/// The coordinator's gateway binds the person narrowed (#1881, #1875): its operator reads see no grant
/// the binding left out, so a read is never wider than the coordinator's.
fn as_bound(mut principal: Principal, invocation: &MethodContext) -> Principal {
    let binding = principal_of(invocation);
    if let Some(binding) = binding.filter(|binding| binding.meta.transport == AuditTransport::Coordinator) {
        principal
            .permissions
            .retain(|held| binding.principal.permissions.contains(held));
    }
    principal
}

/// Tells the operator reads what the daemon answers, once that is known.
pub fn name_methods(names: &MethodNames, table: &MethodTable) {
    // Set once, by the one caller that makes the table.
    let _ = names.set(table.keys().cloned().collect());
}
