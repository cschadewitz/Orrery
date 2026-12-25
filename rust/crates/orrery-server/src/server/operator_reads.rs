//! The operator reads in the daemon: what `operator.*` answers from, and as whom (`ctx.operatorReads` of
//! packages/daemon/src/server.ts).

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::configuration_generation::ConfigurationGenerations;
use orrery_admission::revision::input::{BoundaryStatus, RevisionBoundary};
use orrery_auth::audit::AuditTransport;
use orrery_auth::errors::{auth_forbidden, auth_required};
use orrery_auth::resources::RunAccessKind;
use orrery_auth::{MethodContext, Permission, Principal, holds, principal_of};
use orrery_base::{ErrorCode, Json, LocalBoxFuture, OrreryError, Result, json};
use orrery_control::continuation_admission::ContinuationAdmissionModel;
use orrery_core::features::feature_enabled;
use orrery_js::json::{stringify, to_value};
use orrery_protocol::PROTOCOL_VERSION;
use orrery_protocol::generated::config::ConfigGenerationStatus;
use orrery_protocol::generated::live_input::{LiveDecisionTarget, LiveInputViewState};
use orrery_protocol::generated::operator_boundary_projection::OperatorBoundaryProjection;
use orrery_protocol::generated::operator_reads::{
    OperatorCollection, OperatorDiscoveryProtocol, OperatorPageParams, OperatorRow, OperatorTarget,
};
use orrery_reads::operator_read_model::{
    AllowsRun, ArtifactReads, BoundaryReads, DefinitionFor, EventCollections, LinkedDocuments, LiveInputs,
    OperatorCollections, OperatorReadModel, OperatorReadOptions, event_snapshot, keyed_digest,
    operator_event_collections, operator_generation_collections, operator_linked_document_collections,
    operator_pinned_graph,
};
use orrery_reads::operator_workspace_collections::{
    list_agents, operator_agent_collections, operator_plan_collections,
};
use orrery_reads::read_model::{ListedDecision, ReadModel};
use orrery_reads::{AgentModel, PlanModel};
use orrery_schema::Parse as _;
use orrery_store::{EventStore, LeaseStore};
use orrery_sys::crypto::random_bytes;

use super::operator::LateTable;
use crate::callers::{Callers, WorkspaceCallers};
use crate::methods::{MethodSources, OperatorReads};

/// The revision boundaries of one run. Its caller is authorized for the run before it asks.
pub type ReadBoundaries = Rc<dyn Fn(String) -> LocalBoxFuture<'static, Result<Vec<RevisionBoundary>>>>;

/// What the operator reads answer from. A method is mounted only when what it reads is here;
/// `operator.discover` and `operator.page` always are.
pub struct OperatorSources {
    pub events: Rc<dyn EventStore>,
    /// Without them a run shows its recorded status, and says so.
    pub leases: Option<Rc<dyn LeaseStore>>,
    pub live: Option<Rc<dyn LiveInputs>>,
    pub documents: Option<LinkedDocuments>,
    /// The graph of a run is that of the definition it was admitted with.
    pub definition_for: Option<DefinitionFor>,
    /// `operator.preflight`, and the collections of the active configuration.
    pub generations: Option<Rc<ConfigurationGenerations>>,
    /// `operator.config`
    pub config_status: Option<Rc<dyn Fn() -> LocalBoxFuture<'static, Result<ConfigGenerationStatus>>>>,
    /// `operator.artifact`
    pub artifacts: Option<Rc<dyn ArtifactReads>>,
    /// Which decisions can be sent back now (`inputs.revise`).
    pub revision_boundaries: Option<ReadBoundaries>,
    /// The `agents` collection (2.84, #1882), paged only with the `coordinator` flag on.
    pub agents: Option<Rc<AgentModel>>,
    /// The `plans`, `planItems` and `schedule` collections (2.84), likewise.
    pub plans: Option<Rc<PlanModel>>,
}

impl OperatorSources {
    pub fn new(events: Rc<dyn EventStore>) -> Self {
        OperatorSources {
            events,
            leases: None,
            live: None,
            documents: None,
            definition_for: None,
            generations: None,
            config_status: None,
            artifacts: None,
            revision_boundaries: None,
            agents: None,
            plans: None,
        }
    }
}

/// The live coordinator's revision counts what happens in it, so it goes out only as a digest.
struct KeyedLive {
    live: Rc<dyn LiveInputs>,
    key: Rc<[u8]>,
}

impl LiveInputs for KeyedLive {
    fn state(&self, target: &LiveDecisionTarget) -> LiveInputViewState {
        self.live.state(target)
    }

    fn revision(&self) -> String {
        keyed_digest(&self.key, &self.live.revision())
    }
}

/// The operator reads, on a daemon with an identity and token authentication. `table` is the
/// daemon's finished table: what a caller may use of it is what `operator.discover` lists.
pub(super) fn operator_reads(
    operator: Option<OperatorSources>,
    sources: &MethodSources,
    table: &LateTable,
) -> Option<OperatorReads> {
    let callers = sources.callers.clone()?;
    let options = discovery(&callers, sources, table)?;
    let Some(operator) = operator else {
        // A host-only mount still needs authenticated discovery; no unrelated run sources are implied.
        return sources.host_resource_read.is_some().then(|| OperatorReads {
            methods: vec!["operator.discover"],
            model: Rc::new(move |call| {
                let caller = Caller::of(call, callers.clone())?;
                OperatorReadModel::new(OperatorReadOptions {
                    current: Rc::new(move || {
                        let current = caller.same_principal();
                        Box::pin(async move { current })
                    }),
                    ..options.clone()
                })
            }),
        });
    };
    let mounted = [
        ("operator.discover", true),
        ("operator.page", true),
        ("operator.preflight", operator.generations.is_some()),
        ("operator.config", operator.config_status.is_some()),
        ("operator.artifact", operator.artifacts.is_some()),
    ];
    let key: Rc<[u8]> = Rc::from(random_bytes::<32>());
    let coordinator_reads = feature_enabled("coordinator");
    let options = OperatorReadOptions {
        collections: collections(&operator, &options.allows_run, &key, coordinator_reads),
        generations: operator.generations.clone(),
        config_status: operator.config_status.clone(),
        artifacts: operator.artifacts.clone(),
        cursor_key: Some(key.to_vec()),
        coordinator_reads,
        ..options
    };
    let boundaries = Rc::new(BoundarySources {
        callers,
        events: operator.events,
        reads: sources.reads.clone(),
        continuations: sources.continuations().map(|(model, callers)| (model.clone(), callers)),
        revisions: operator.revision_boundaries,
        target: options.target.clone(),
        key,
    });
    let model = move |call: MethodContext| {
        let caller = Rc::new(Caller::of(call, boundaries.callers.clone())?);
        let boundary = CallerBoundaries {
            caller: caller.clone(),
            sources: boundaries.clone(),
            captured: RefCell::default(),
        };
        OperatorReadModel::new(OperatorReadOptions {
            current: Rc::new(move || {
                let current = caller.current();
                Box::pin(async move { current })
            }),
            boundary: Some(Rc::new(boundary)),
            ..options.clone()
        })
    };
    let mounted = mounted.into_iter().filter(|(_, wired)| *wired);
    Some(OperatorReads {
        methods: mounted.map(|(name, _)| name).collect(),
        model: Rc::new(model),
    })
}

/// What `operator.discover` answers from. Each call replaces `current` with its own caller.
fn discovery(callers: &Callers, sources: &MethodSources, table: &LateTable) -> Option<OperatorReadOptions> {
    let identity = sources.identity.as_ref()?;
    let target = OperatorTarget {
        workspace_id: identity.workspace_id.clone(),
        instance_id: identity.instance_id.clone(),
    };
    let protocol = OperatorDiscoveryProtocol {
        major: PROTOCOL_VERSION.major,
        minor: PROTOCOL_VERSION.minor,
    };
    let runs = callers.authorizer.clone();
    let allows_run: AllowsRun = Rc::new(move |principal, run_id| {
        let (authorizer, principal, run_id) = (runs.clone(), principal.clone(), run_id.to_owned());
        Box::pin(async move { authorizer.runs.allows(&principal, &run_id, RunAccessKind::Act).await })
    });
    let (authorizer, table) = (callers.authorizer.clone(), table.clone());
    Some(OperatorReadOptions::new(
        target,
        sources.orrery_version.clone(),
        protocol,
        Rc::new(|| Box::pin(async { Err(auth_required()) })),
        allows_run,
        Rc::new(move |principal| {
            let table = table.get();
            let names = table.iter().flat_map(|table| table.keys()).map(String::as_str);
            let permitted = authorizer.permitted_methods(principal, names);
            permitted.into_iter().map(str::to_owned).collect()
        }),
    ))
}

fn collections(
    operator: &OperatorSources,
    allows_run: &AllowsRun,
    key: &Rc<[u8]>,
    coordinator_reads: bool,
) -> OperatorCollections {
    let live = operator.live.clone().map(|live| {
        let key = key.clone();
        Rc::new(KeyedLive { live, key }) as _
    });
    let mut collections = operator_event_collections(EventCollections {
        events: operator.events.clone(),
        leases: operator.leases.clone(),
        allows_run: allows_run.clone(),
        live,
    });
    collections.extend(operator.generations.iter().flat_map(operator_generation_collections));
    collections.extend(operator.documents.iter().flat_map(operator_linked_document_collections));
    if let Some(definition_for) = &operator.definition_for {
        let active = collections.get(&OperatorCollection::Graph).cloned();
        let graph = operator_pinned_graph(operator.events.clone(), definition_for.clone(), active);
        collections.insert(OperatorCollection::Graph, graph);
    }
    // The workspace reads a coordinator needs (2.84, #1882): wired only with the flag on.
    if coordinator_reads {
        let agents = operator.agents.iter().cloned();
        collections.extend(agents.flat_map(|agents| operator_agent_collections(list_agents(agents))));
        let plans = operator.plans.iter().cloned();
        collections.extend(plans.flat_map(|plans| operator_plan_collections(plans, allows_run.clone())));
    }
    collections
}

/// The caller of one invocation, whose credential is looked up again at every step.
struct Caller {
    call: MethodContext,
    principal_id: String,
    credential_id: String,
    callers: Rc<Callers>,
}

impl Caller {
    fn of(call: MethodContext, callers: Rc<Callers>) -> Result<Self> {
        let bound = &principal_of(&call).ok_or_else(auth_required)?.principal;
        let credential_id = bound.credential_id.clone().filter(|id| !id.is_empty());
        Ok(Caller {
            principal_id: bound.id.clone(),
            credential_id: credential_id.ok_or_else(auth_required)?,
            call,
            callers,
        })
    }

    /// The credential as it is now, still of the principal the call was bound with.
    fn same_principal(&self) -> Result<Principal> {
        let principal = self.callers.current(&self.credential_id)?;
        if principal.id != self.principal_id {
            return Err(auth_forbidden());
        }
        Ok(principal)
    }

    /// The coordinator's gateway binds the person narrowed (#1881, #1875): its operator reads see no grant
    /// the binding left out, so a read is never wider than the coordinator's.
    fn current(&self) -> Result<Principal> {
        let mut principal = self.callers.current(&self.credential_id)?;
        let binding = principal_of(&self.call);
        if let Some(binding) = binding.filter(|binding| binding.meta.transport == AuditTransport::Coordinator) {
            let given = &binding.principal.permissions;
            principal.permissions.retain(|held| given.contains(held));
        }
        Ok(principal)
    }
}

/// What the boundaries of a run's rows are read from.
struct BoundarySources {
    callers: Rc<Callers>,
    events: Rc<dyn EventStore>,
    reads: Option<Rc<ReadModel>>,
    continuations: Option<(Rc<ContinuationAdmissionModel>, WorkspaceCallers)>,
    revisions: Option<ReadBoundaries>,
    target: OperatorTarget,
    key: Rc<[u8]>,
}

/// The boundaries of one run as a page observed them, which its rows are made with.
struct Captured {
    run_id: String,
    collection: OperatorCollection,
    boundaries: Vec<RevisionBoundary>,
    continuation: Option<String>,
}

struct CallerBoundaries {
    caller: Rc<Caller>,
    sources: Rc<BoundarySources>,
    captured: RefCell<Option<Captured>>,
}

fn may_revise(principal: &Principal) -> bool {
    holds(principal, Permission::InputsAnswer) && holds(principal, Permission::RunsControl)
}

fn run_state(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::RunState, message)
}

/// A durable decision: one that no live call waits for.
fn is_decision(params: &OperatorPageParams, row: &OperatorRow) -> bool {
    params.collection == OperatorCollection::Inputs && row.kind == "decision" && row.live.is_none()
}

impl CallerBoundaries {
    /// The caller, who may read the run that `params` and the row name.
    async fn check_run(&self, params: &OperatorPageParams, row: Option<&OperatorRow>) -> Result<(Principal, String)> {
        let caller = &self.caller;
        let principal = caller.current()?;
        let run_id = params.run_id.clone().filter(|run_id| !run_id.is_empty());
        let run_id = run_id.ok_or_else(auth_forbidden)?;
        let runs = &self.sources.callers.authorizer.runs;
        if principal.id != caller.principal_id
            || principal.credential_id.as_ref() != Some(&caller.credential_id)
            || !holds(&principal, Permission::RunsRead)
            || row.is_some_and(|row| row.run_id.as_ref() != Some(&run_id))
            || !runs.allows(&principal, &run_id, RunAccessKind::Act).await?
        {
            return Err(auth_forbidden());
        }
        Ok((principal, run_id))
    }

    async fn same_authority(&self, params: &OperatorPageParams, before: &Principal) -> Result<()> {
        let (latest, _) = self.check_run(params, None).await?;
        if latest.permissions == before.permissions && latest.scope == before.scope {
            return Ok(());
        }
        Err(auth_forbidden())
    }

    async fn declaration(&self, params: &OperatorPageParams, row: &OperatorRow) -> Result<Option<String>> {
        let (principal, run_id) = self.check_run(params, Some(row)).await?;
        if !is_decision(params, row) {
            return Ok(None);
        }
        let given = |id: &Option<String>| id.clone().filter(|id| !id.is_empty());
        let named = given(&row.node_id).zip(given(&row.step_run_id));
        let request = given(&row.request_id).filter(|request| *request == row.id);
        let (Some((node_id, step_run_id)), Some(id), Some(options), Some(reads)) =
            (named, request, &row.options, &self.sources.reads)
        else {
            return Err(run_state("The pinned input declaration is unavailable"));
        };
        let decision = ListedDecision {
            id: &id,
            run_id: &run_id,
            step_run_id: &step_run_id,
            node_id: Some(&node_id),
            options: options.iter().map(|option| option.id.as_str()).collect(),
        };
        let action = reads.decision_revision_action_id(&decision).await?;
        self.same_authority(params, &principal).await?;
        Ok(action)
    }

    /// The one boundary of this row that waits, as the page observed it.
    fn waiting(&self, row: &OperatorRow) -> Option<RevisionBoundary> {
        let captured = self.captured.borrow();
        let boundaries = captured.iter().flat_map(|captured| &captured.boundaries);
        let mut matching = boundaries.filter(|boundary| {
            let target = &boundary.target;
            Some(&target.run_id) == row.run_id.as_ref()
                && Some(&target.step_run_id) == row.step_run_id.as_ref()
                && target.request_id == row.id
                && boundary.status == BoundaryStatus::Waiting
        });
        let found = matching.next()?.clone();
        matching.next().is_none().then_some(found)
    }
}

#[async_trait(?Send)]
impl BoundaryReads for CallerBoundaries {
    async fn row(&self, params: &OperatorPageParams, row: OperatorRow) -> Result<Json> {
        let (principal, run_id) = self.check_run(params, Some(&row)).await?;
        let of_this_page = |captured: &Captured| captured.run_id == run_id && captured.collection == params.collection;
        let captured = self
            .captured
            .borrow()
            .as_ref()
            .filter(|captured| of_this_page(captured))
            .map(|captured| captured.continuation.clone());
        let continuation = captured.ok_or_else(|| run_state("Operator boundary observation is unavailable"))?;
        let mut after = to_value(&row);
        let declared = self.declaration(params, &row).await?;
        if params.collection == OperatorCollection::Runs && row.kind == "run" {
            let state = match &continuation {
                _ if self.sources.continuations.is_none() => "unsupported",
                Some(_) => "available",
                None => "unavailable",
            };
            after["continuationState"] = state.into();
            if let Some(boundary) = continuation {
                after["expectedBoundary"] = boundary.into();
            }
        } else if is_decision(params, &row) {
            if let Some(action) = &declared {
                after["revisionActionId"] = action.as_str().into();
            }
            if may_revise(&principal) {
                let revises = declared.as_ref().is_some_and(|action| !action.is_empty());
                let state = if !revises || self.sources.revisions.is_none() {
                    "unsupported"
                } else if let Some(boundary) = self.waiting(&row) {
                    after["revision"] = json!({
                        "target": boundary.target,
                        "capability": boundary.capability,
                        "destinationDescription": boundary.destination_description,
                    });
                    "available"
                } else {
                    "unavailable"
                };
                after["revisionState"] = state.into();
            }
        }
        self.same_authority(params, &principal).await?;
        let mut projection = json!({ "params": params, "before": row, "after": after });
        if let Some(declared) = declared {
            projection["declaredRevisionActionId"] = declared.into();
        }
        Ok(to_value(&OperatorBoundaryProjection::parse(&projection)?.after))
    }

    async fn declared_revision_action_id(
        &self,
        params: &OperatorPageParams,
        row: OperatorRow,
    ) -> Result<Option<String>> {
        self.declaration(params, &row).await
    }

    async fn revision(&self, params: &OperatorPageParams) -> Result<String> {
        let sources = &self.sources;
        let (principal, run_id) = self.check_run(params, None).await?;
        let snapshot = event_snapshot(sources.events.clone(), params).await?;
        let of_inputs = params.collection == OperatorCollection::Inputs;
        let boundaries = match &sources.revisions {
            Some(read) if of_inputs && may_revise(&principal) => read(run_id.clone()).await?,
            _ => Vec::new(),
        };
        let continuation = match &sources.continuations {
            Some((model, callers)) if params.collection == OperatorCollection::Runs => {
                let access = callers.continuation(&self.caller.call)?;
                model.expected_boundary(&run_id, access).await?
            }
            _ => None,
        };
        let continuation = continuation.filter(|boundary| !boundary.is_empty());
        self.same_authority(params, &principal).await?;
        if snapshot.current_revision().await? != snapshot.revision {
            return Err(run_state("Operator boundary changed during observation"));
        }
        let observed = json!([
            sources.target,
            run_id,
            params.collection,
            snapshot.revision,
            boundaries,
            continuation,
        ]);
        *self.captured.borrow_mut() = Some(Captured {
            run_id,
            collection: params.collection,
            boundaries,
            continuation,
        });
        Ok(keyed_digest(&sources.key, &stringify(&observed)))
    }
}
