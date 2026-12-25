//! The operator reads in the daemon: what `operator.*` answers from, and as whom.

use std::cell::OnceCell;
use std::rc::Rc;

use orrery_admission::configuration_generation::ConfigurationGenerations;
use orrery_auth::audit::AuditTransport;
use orrery_auth::errors::{auth_invalid, auth_required};
use orrery_auth::resources::RunAccessKind;
use orrery_auth::{Authorizer, DaemonAuthOptions, MethodContext, MethodTable, Principal, principal_of};
use orrery_base::{LocalBoxFuture, Result};
use orrery_core::features::feature_enabled;
use orrery_protocol::generated::config::ConfigGenerationStatus;
use orrery_protocol::generated::operator_reads::{OperatorDiscoveryProtocol, OperatorTarget};
use orrery_protocol::{HelloResultIdentity, PROTOCOL_VERSION};
use orrery_reads::operator_read_model::{
    AllowsRun, ArtifactReads, OperatorCollections, OperatorReadModel, OperatorReadOptions,
};
use orrery_reads::operator_workspace_collections::{
    list_agents, operator_agent_collections, operator_plan_collections,
};
use orrery_reads::{AgentModel, PlanModel};
use orrery_sys::crypto::random_bytes;

use crate::methods::OperatorReads;

/// What the operator reads answer from. A method is mounted only when what it reads is here;
/// `operator.discover` and `operator.page` always are.
#[derive(Default)]
pub struct OperatorSources {
    pub collections: OperatorCollections,
    /// The workspace reads a coordinator needs (2.84, #1882): paged only with the `coordinator` flag on.
    pub agents: Option<Rc<AgentModel>>,
    pub plans: Option<Rc<PlanModel>>,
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
pub fn operator_reads(
    sources: Option<OperatorSources>,
    auth: &DaemonAuthOptions,
    authorizer: &Rc<Authorizer>,
    identity: Option<&HelloResultIdentity>,
    orrery_version: &str,
) -> (Option<OperatorReads>, MethodNames) {
    let names = MethodNames::default();
    let (Some(sources), Some(identity), Some(token)) = (sources, identity, auth.token()) else {
        return (None, names);
    };
    let methods = [
        ("operator.discover", true),
        ("operator.page", true),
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
    let allows_run: AllowsRun = Rc::new(move |principal, run_id| {
        let (authorizer, principal, run_id) = (allowed.clone(), principal.clone(), run_id.to_owned());
        Box::pin(async move { authorizer.runs.allows(&principal, &run_id, RunAccessKind::Act).await })
    });
    let coordinator_reads = feature_enabled("coordinator");
    let mut collections = sources.collections;
    if coordinator_reads {
        if let Some(agents) = sources.agents {
            collections.extend(operator_agent_collections(list_agents(agents)));
        }
        if let Some(plans) = sources.plans {
            collections.extend(operator_plan_collections(plans, allows_run.clone()));
        }
    }
    let operations = {
        let (authorizer, names) = (authorizer.clone(), names.clone());
        move |principal: &Principal| {
            let names = names.get().map(Vec::as_slice).unwrap_or_default();
            let permitted = authorizer.permitted_methods(principal, names.iter().map(String::as_str));
            permitted.into_iter().map(str::to_owned).collect()
        }
    };
    let options = OperatorReadOptions {
        collections,
        generations: sources.generations,
        config_status: sources.config_status,
        artifacts: sources.artifacts,
        cursor_key: Some(random_bytes::<32>().to_vec()),
        coordinator_reads,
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
            allows_run,
            Rc::new(operations),
        )
    };
    let model = move |invocation: MethodContext| {
        let bound = &principal_of(&invocation).ok_or_else(auth_required)?.principal;
        let credential_id = bound.credential_id.clone().ok_or_else(auth_required)?;
        let credentials = credentials.clone();
        OperatorReadModel::new(OperatorReadOptions {
            current: Rc::new(move || {
                let checked = credentials.current(&credential_id).map_err(|_| auth_invalid());
                let current = checked.map(|principal| as_bound(principal, &invocation));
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
