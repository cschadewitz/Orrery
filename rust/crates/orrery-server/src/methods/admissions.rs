//! Direct admission and the receipts of admissions: `runs.admit`, `runs.recover` and `admissions.*`. The
//! caller's authority is the credential's own at each step, which the server binds here and never the
//! params.

use std::rc::Rc;

use orrery_admission::checkpoint_admission::CheckpointAdmissionCommand;
use orrery_auth::credentials::CredentialStore;
use orrery_auth::errors::{auth_invalid, auth_required};
use orrery_auth::guard::{Authorizer, principal_of};
use orrery_auth::{MethodContext, MethodTable};
use orrery_base::{Json, Result};
use orrery_control::admission_retry::{
    AdmissionAuthorities, AdmissionRetryModel, CredentialAuthorities, PrincipalAdmissionAuthority,
    check_admission_scope, new_admission_fence,
};
use orrery_control::admit_field::{coordinator_to_record, takes_coordinator_field};
use orrery_delegation::peer_bridge::collaboration_to_record;
use orrery_js::json::to_value;
use orrery_model::MutationActor;
use orrery_model::admission_retry::{RetryOperationKind, RetryOptions, RetryResult, in_journal_order};
use orrery_model::submission::DirectAdmissionCommand;
use orrery_protocol::generated::admission_retry::{
    ADMISSIONS_FENCE_PARAMS_SCHEMA, ADMISSIONS_FIND_PARAMS_SCHEMA, ADMISSIONS_GET_PARAMS_SCHEMA,
    ADMISSIONS_RECONCILE_PARAMS_SCHEMA, AdmissionsReconcileParamsKind, RUNS_ADMIT_PARAMS_SCHEMA,
};
use orrery_protocol::generated::recovery::RUNS_RECOVER_PARAMS_SCHEMA;
use orrery_protocol::{
    AdmissionsFenceParams, AdmissionsFindParams, AdmissionsGetParams, AdmissionsReconcileParams, RunsAdmitParams,
    RunsRecoverParams,
};

use super::{MethodSources, row};

/// The admissions of a daemon with token authentication: whose they are is what a credential says.
#[derive(Clone)]
pub struct Admissions {
    pub model: AdmissionRetryModel,
    pub workspace_id: String,
    pub credentials: Rc<CredentialStore>,
    pub authorizer: Rc<Authorizer>,
}

impl Admissions {
    /// What this call may do with admissions. Read calls have no mutation actor, so the actor is bound
    /// from the authenticated context.
    fn authorities(&self, ctx: &MethodContext) -> Result<CredentialAuthorities> {
        let bound = &principal_of(ctx).ok_or_else(auth_required)?.principal;
        let credential_id = bound.credential_id.clone().filter(|id| !id.is_empty());
        let credential_id = credential_id.ok_or_else(auth_required)?;
        let (credentials, id) = (self.credentials.clone(), credential_id.clone());
        Ok(CredentialAuthorities {
            direct: PrincipalAdmissionAuthority {
                workspace_id: self.workspace_id.clone(),
                actor: MutationActor {
                    principal_id: bound.id.clone(),
                    credential_id: Some(credential_id),
                    via: None,
                },
                principal: Rc::new(move || {
                    let current = credentials.current(&id).map_err(|_| auth_invalid());
                    Box::pin(async { current })
                }),
                authorizer: self.authorizer.clone(),
            },
            execution: ctx.execution_resume_authority.clone(),
        })
    }
}

/// The optional `runs.admit` fields this daemon takes, which `hello.admitFields` lists: `coordinator`
/// (2.87, #1893) while the incubating flag of that name is on, and `collaboration` (#376, 2.102) only
/// when it serves the delegation bridge for what it records. The coordinator's gateway asks the same
/// list before it sends the field, so a daemon never receives a field it does not take.
pub fn admit_fields(sources: &MethodSources) -> Vec<&'static str> {
    let mut fields = vec![
        "origin",
        "gitRef",
        "sensitiveVars",
        "protectedValues",
        "expectedGitRefObject",
    ];
    if takes_coordinator_field() {
        fields.push("coordinator");
    }
    if bridges_collaboration(sources) {
        fields.push("collaboration");
    }
    fields
}

/// `peers.bridge.*` are listed on the same terms.
fn bridges_collaboration(sources: &MethodSources) -> bool {
    sources.peer_bridge.is_some() && sources.control.is_some()
}

fn retry(idempotency_key: Option<String>) -> RetryOptions {
    RetryOptions { idempotency_key }
}

pub fn add(table: &mut MethodTable, admissions: &Admissions, sources: &Rc<MethodSources>) {
    let bridges = bridges_collaboration(sources);
    let workspace_id = sources.identity.as_ref().map(|identity| identity.workspace_id.clone());
    let from = (admissions.clone(), bridges, workspace_id);
    row!(
        table,
        with & RUNS_ADMIT_PARAMS_SCHEMA,
        from,
        "runs.admit",
        |(admissions, bridges, workspace_id), params, ctx| {
            let RunsAdmitParams {
                idempotency_key,
                expected_scope,
                ..
            } = &params;
            let (retry, expected_scope) = (retry(idempotency_key.clone()), expected_scope.clone());
            let command = command_of(params, &ctx, bridges, workspace_id.as_deref())?;
            let authorities = admissions.authorities(&ctx)?;
            check_admission_scope(expected_scope.as_ref(), &authorities).await?;
            let direct = authorities.direct().await?;
            admissions.model.admit(&command, retry, direct).await
        }
    );
    if admissions.model.supports_checkpoints() {
        row!(
            table,
            with & RUNS_RECOVER_PARAMS_SCHEMA,
            admissions,
            "runs.recover",
            |admissions, params, ctx| {
                let RunsRecoverParams {
                    run_id,
                    checkpoint,
                    idempotency_key,
                    expected_scope,
                } = params;
                let command = CheckpointAdmissionCommand { run_id, checkpoint };
                let authorities = admissions.authorities(&ctx)?;
                check_admission_scope(expected_scope.as_ref(), &authorities).await?;
                let recovered = admissions.model.recover(&command, retry(idempotency_key), &authorities);
                Ok(match recovered.await? {
                    RetryResult::Resolved {
                        operation_id, result, ..
                    } => {
                        let mut answer = in_journal_order(&result);
                        answer["operationId"] = Json::from(operation_id);
                        answer
                    }
                    pending => to_value(&pending),
                })
            }
        );
    }
    row!(
        table,
        with & ADMISSIONS_GET_PARAMS_SCHEMA,
        admissions,
        "admissions.get",
        |admissions, params, ctx| {
            let AdmissionsGetParams {
                operation_id,
                expected_scope,
            } = params;
            let authorities = admissions.authorities(&ctx)?;
            check_admission_scope(expected_scope.as_ref(), &authorities).await?;
            admissions.model.inspect(&operation_id, &authorities).await
        }
    );
    row!(
        table,
        with & ADMISSIONS_FIND_PARAMS_SCHEMA,
        admissions,
        "admissions.find",
        |admissions, params, ctx| {
            let AdmissionsFindParams {
                idempotency_key,
                expected_scope,
            } = params;
            let authorities = admissions.authorities(&ctx)?;
            check_admission_scope(expected_scope.as_ref(), &authorities).await?;
            admissions.model.find(&idempotency_key, &authorities).await
        }
    );
    row!(
        table,
        with & ADMISSIONS_FENCE_PARAMS_SCHEMA,
        admissions,
        "admissions.fence",
        |admissions, params, ctx| {
            let AdmissionsFenceParams {
                idempotency_key,
                workflow_id,
                expected_scope,
            } = params;
            let authorities = admissions.authorities(&ctx)?;
            check_admission_scope(Some(&expected_scope), &authorities).await?;
            admissions
                .model
                .fence(&idempotency_key, &workflow_id, &authorities)
                .await
        }
    );
    let from = (admissions.clone(), sources.maintenance.clone());
    row!(
        table,
        with & ADMISSIONS_RECONCILE_PARAMS_SCHEMA,
        from,
        "admissions.reconcile",
        |(admissions, maintenance), params, ctx| {
            let AdmissionsReconcileParams {
                operation_id,
                expected_scope,
                kind,
            } = params;
            let authorities = admissions.authorities(&ctx)?;
            check_admission_scope(expected_scope.as_ref(), &authorities).await?;
            let kind = kind.map(|kind| match kind {
                AdmissionsReconcileParamsKind::RunRecover => RetryOperationKind::RunRecover,
            });
            let fence = new_admission_fence(maintenance.as_ref());
            admissions
                .model
                .reconcile(&operation_id, &authorities, &fence, kind)
                .await
        }
    );
}

/// The command to admit, with what this daemon records of the coordinator (#1893) and of the parent's
/// collaboration group (#376) it comes through: records, never authority.
fn command_of(
    params: RunsAdmitParams,
    ctx: &MethodContext,
    bridges: bool,
    workspace_id: Option<&str>,
) -> Result<DirectAdmissionCommand> {
    let coordinator = coordinator_to_record(params.coordinator.as_ref(), ctx.mutation_actor.as_ref(), workspace_id)?;
    let origin = params.origin.as_ref().map(|origin| origin.workspace_id.as_str());
    let collaboration = collaboration_to_record(params.collaboration, bridges, workspace_id, origin)?;
    Ok(DirectAdmissionCommand {
        workflow_id: params.workflow_id,
        vars: Some(params.vars.into_iter().collect()),
        workflow_version: params.workflow_version,
        expected_workflow_revision: params.expected_workflow_revision,
        expected_config_generation: params.expected_config_generation,
        request_id: params.request_id,
        work_item_id: params.work_item_id,
        origin: params.origin,
        coordinator,
        collaboration,
        git_ref: params.git_ref,
        expected_git_ref_object: params.expected_git_ref_object,
        sensitive_vars: params.sensitive_vars,
        protected_values: params.protected_values,
        fence: false,
    })
}
