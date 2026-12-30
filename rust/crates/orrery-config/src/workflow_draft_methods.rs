//! The `workflowDrafts.*` methods (#180). Like template authoring they sit on the
//! configuration model and its authority: reading a draft is a configuration read, and every
//! other method - opening one included, since it writes a file - is a configuration write,
//! present only when the daemon is writable.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::method::{ConfigurationAccess, IdCheck, Method, MethodContext, MethodTable, params_of};
use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_model::MutationActor;
use orrery_model::WorkflowDefinition;
use orrery_protocol::generated::templates::Identity;
use orrery_protocol::generated::workflow_drafts::WORKFLOW_DRAFT_METHOD_CONTRACTS;
use orrery_protocol::{
    WorkflowCreateSource, WorkflowDeleteParams, WorkflowDraftCreateParams, WorkflowDraftDryRunParams,
    WorkflowDraftDryRunResult, WorkflowDraftMethodWorkflowDraftsApplyParams,
    WorkflowDraftMethodWorkflowDraftsDiscardResult, WorkflowDraftMethodWorkflowDraftsListNewParams,
    WorkflowDraftMethodWorkflowDraftsPublishParams, WorkflowRenameParams,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::template_methods::{Authoring, authority};
use crate::workflow_drafts::{Admit, DraftRevision};
use crate::{Check, DraftCaller, WorkflowDraftService};

/// The legacy loopback transport has no principal; it is owner-authorized, and its drafts are
/// filed under one fixed owner. An authenticated call always carries the guard's actor.
const LOCAL_OWNER: &str = "local";

/// The part of the control model a dry run needs.
#[async_trait(?Send)]
pub trait DryRunControl {
    async fn dry_run(
        &self,
        definition: WorkflowDefinition,
        draft_revision: i64,
        params: WorkflowDraftDryRunParams,
        actor: Option<MutationActor>,
        bound: DryRunBound,
    ) -> Result<WorkflowDraftDryRunResult>;
}

/// The part of the read model that saving a run as a workflow needs.
#[async_trait(?Send)]
pub trait RecordedRuns {
    /// The graph a one-off run recorded when it started (#2446), for saving it as a workflow.
    async fn one_off_run_definition(&self, run_id: &str) -> Result<WorkflowDefinition>;
}

#[derive(Clone, Default)]
pub struct DryRunBound {
    /// The caller's current authority, rechecked immediately before the simulation is created.
    pub authorize: Option<Check>,
    /// Persist who owns the root before anything drives it, as `runs.start` does.
    pub attribute_started_run: Option<IdCheck>,
    /// Makes the simulation, authority check included, inside the source's own critical section
    /// (the draft's lock): `bind` is asked after the authority check, synchronously, the last thing
    /// before the run is made. Only the making is inside it; the simulation is driven after.
    pub admit: Option<Admit>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Target {
    workflow_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Mutation {
    workflow_id: String,
    expected_revision: i64,
}

impl From<Mutation> for DraftRevision {
    fn from(params: Mutation) -> Self {
        DraftRevision {
            workflow_id: params.workflow_id,
            expected_revision: params.expected_revision,
        }
    }
}

struct Service {
    model: Rc<WorkflowDraftService>,
    caller: DraftCaller,
}

fn service(authoring: &Authoring, ctx: &MethodContext) -> Result<Service> {
    match (&authoring.config, &authoring.identity) {
        (Some(config), Some(_)) if config.can_apply() => Ok(Service {
            model: config.workflow_drafts.clone(),
            caller: DraftCaller {
                principal_id: ctx
                    .mutation_actor
                    .as_ref()
                    .map_or_else(|| LOCAL_OWNER.to_owned(), |actor| actor.principal_id.clone()),
                read: authority(ctx, ConfigurationAccess::READ),
                write: authority(ctx, ConfigurationAccess::WRITE),
                instance: ctx.coordinator_draft_instance.clone(),
            },
        }),
        _ => Err(OrreryError::new(
            ErrorCode::NotSupported,
            "Workflow drafts require a workspace identity and configuration generations.",
        )),
    }
}

/// `control` is absent when the daemon is read-only, and then only the reads are in the table. `runs` is
/// absent when it serves no store.
pub fn workflow_draft_methods(
    config: Option<Rc<crate::ConfigModel>>,
    identity: Option<Identity>,
    control: Option<Rc<dyn DryRunControl>>,
    runs: Option<Rc<dyn RecordedRuns>>,
) -> MethodTable {
    let authoring = Rc::new(Authoring { config, identity });
    let mut table = MethodTable::new();
    let mut add = Adder {
        table: &mut table,
        authoring: &authoring,
    };
    add.method("workflowDrafts.get", |s, params: Target| async move {
        s.model.get(params.workflow_id, s.caller).await
    });
    add.method(
        "workflowDrafts.listNew",
        |s, _params: WorkflowDraftMethodWorkflowDraftsListNewParams| async move { s.model.list_new(s.caller).await },
    );
    let Some(control) = control else { return table };
    add.method("workflowDrafts.open", |s, params: Target| async move {
        s.model.open(params.workflow_id, s.caller).await
    });
    add.create(runs);
    add.method(
        "workflowDrafts.apply",
        |s, params: WorkflowDraftMethodWorkflowDraftsApplyParams| async move {
            let revision = DraftRevision {
                workflow_id: params.workflow_id,
                expected_revision: params.expected_revision,
            };
            s.model.apply(revision, params.ops, s.caller).await
        },
    );
    add.method("workflowDrafts.undo", |s, params: Mutation| async move {
        s.model.undo(params.into(), s.caller).await
    });
    add.method("workflowDrafts.redo", |s, params: Mutation| async move {
        s.model.redo(params.into(), s.caller).await
    });
    add.method("workflowDrafts.review", |s, params: Mutation| async move {
        s.model.review(params.into(), s.caller).await
    });
    add.method(
        "workflowDrafts.publish",
        |s, params: WorkflowDraftMethodWorkflowDraftsPublishParams| async move {
            let revision = DraftRevision {
                workflow_id: params.workflow_id,
                expected_revision: params.expected_revision,
            };
            s.model.publish(revision, params.review_token, s.caller).await
        },
    );
    add.dry_run(control);
    add.method("workflowDrafts.discard", |s, params: Mutation| async move {
        s.model.discard(params.into(), s.caller).await?;
        Ok(WorkflowDraftMethodWorkflowDraftsDiscardResult {})
    });
    add.method(
        "workflowDrafts.deleteWorkflow",
        |s, params: WorkflowDeleteParams| async move { s.model.delete_workflow(params, s.caller).await },
    );
    add.method(
        "workflowDrafts.renameWorkflow",
        |s, params: WorkflowRenameParams| async move { s.model.rename_workflow(params, s.caller).await },
    );
    table
}

struct Adder<'a> {
    table: &'a mut MethodTable,
    authoring: &'a Rc<Authoring>,
}

impl Adder<'_> {
    fn method<P, R, F, Fut>(&mut self, name: &str, handle: F)
    where
        P: DeserializeOwned + 'static,
        R: Serialize + 'static,
        F: Fn(Service, P) -> Fut + 'static,
        Fut: Future<Output = Result<R>> + 'static,
    {
        let (authoring, handle) = (self.authoring.clone(), Rc::new(handle));
        let method = Method::new(
            &params_of(&WORKFLOW_DRAFT_METHOD_CONTRACTS, name),
            move |params: P, ctx| {
                let (service, handle) = (service(&authoring, &ctx), handle.clone());
                async move { handle(service?, params).await }
            },
        );
        self.table.insert(name.to_owned(), method);
    }

    fn create(&mut self, runs: Option<Rc<dyn RecordedRuns>>) {
        let authoring = self.authoring.clone();
        let method = Method::new(
            &params_of(&WORKFLOW_DRAFT_METHOD_CONTRACTS, "workflowDrafts.create"),
            move |params: WorkflowDraftCreateParams, ctx| {
                let (authoring, runs) = (authoring.clone(), runs.clone());
                async move {
                    let s = service(&authoring, &ctx)?;
                    let Some(WorkflowCreateSource::Run(from)) = &params.from else {
                        return s.model.create(params, s.caller, None).await;
                    };
                    let run_id = from.run_id.clone();
                    let Some(runs) = runs else {
                        return Err(OrreryError::new(
                            ErrorCode::NotSupported,
                            "this daemon serves no runs to save a workflow from",
                        ));
                    };
                    // A copy of what a run did, so the caller must be able to read that run, at each check of
                    // its authority and again just before the draft is written.
                    let (write, readable) = (s.caller.write, ctx.run_read_authority.clone());
                    let run = run_id.clone();
                    let write: Check = Rc::new(move || {
                        let (write, readable, run) = (write.clone(), readable.clone(), run.clone());
                        Box::pin(async move {
                            write().await?;
                            match readable {
                                Some(readable) => readable(&run).await,
                                None => Ok(()),
                            }
                        })
                    });
                    let recorded = Box::pin(async move { runs.one_off_run_definition(&run_id).await });
                    let caller = DraftCaller { write, ..s.caller };
                    s.model.create(params, caller, Some(recorded)).await
                }
            },
        );
        self.table.insert("workflowDrafts.create".to_owned(), method);
    }

    fn dry_run(&mut self, control: Rc<dyn DryRunControl>) {
        let authoring = self.authoring.clone();
        let method = Method::new(
            &params_of(&WORKFLOW_DRAFT_METHOD_CONTRACTS, "workflowDrafts.dryRun"),
            move |params: WorkflowDraftDryRunParams, ctx| {
                let (authoring, control) = (authoring.clone(), control.clone());
                async move {
                    let s = service(&authoring, &ctx)?;
                    // A covered dry run (#1891) is admitted under the draft's lock, against the live draft:
                    // the person's authority, then the approval's check with the draft as it is then, then
                    // the run is made, before any editor can replace or change the draft.
                    let covered = s.caller.instance.is_some();
                    let revision = DraftRevision {
                        workflow_id: params.workflow_id.clone(),
                        expected_revision: params.expected_revision,
                    };
                    let source = s.model.dry_run_source(revision, s.caller).await?;
                    let authorize = ctx.dry_run_authority.clone().map(|authority| -> Check {
                        let workflow_id = params.workflow_id.clone();
                        Rc::new(move || authority(&workflow_id))
                    });
                    let bound = DryRunBound {
                        authorize,
                        admit: covered.then_some(source.admit),
                        attribute_started_run: ctx.attribute_started_run.clone(),
                    };
                    control
                        .dry_run(
                            source.definition,
                            source.revision,
                            params,
                            ctx.mutation_actor.clone(),
                            bound,
                        )
                        .await
                }
            },
        );
        self.table.insert("workflowDrafts.dryRun".to_owned(), method);
    }
}
