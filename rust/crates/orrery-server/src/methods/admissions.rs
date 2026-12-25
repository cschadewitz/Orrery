//! Work a caller asks for under a key: submitted Requests, admitted and recovered runs, and
//! continuations. Each needs token authentication, because its receipt is one principal's.

use std::rc::Rc;

use orrery_auth::{Method, MethodContext, MethodTable};
use orrery_base::{Json, JsonObject, OrreryError, Result, json};
use orrery_control::admission_retry::{
    AdmissionAuthorities, AdmissionRetryModel, check_admission_scope, new_admission_fence,
};
use orrery_control::admit_field::{coordinator_to_record, takes_coordinator_field};
use orrery_control::continuation_admission::ContinuationAdmissionModel;
use orrery_control::request_submission::RequestSubmissionModel;
use orrery_delegation::peer_bridge::collaboration_to_record;
use orrery_js::json::{from_value, to_value};
use orrery_model::admission_retry::{RetryOperationKind, RetryOptions, RetryResult, in_journal_order};
use orrery_model::submission::DirectAdmissionCommand;
use orrery_protocol::{
    ADMISSIONS_FENCE_PARAMS_SCHEMA, ADMISSIONS_FIND_PARAMS_SCHEMA, ADMISSIONS_GET_PARAMS_SCHEMA,
    ADMISSIONS_RECONCILE_PARAMS_SCHEMA, AdmissionExpectedScope, AdmissionsFenceParams, AdmissionsFindParams,
    AdmissionsGetParams, AdmissionsReconcileParams, CONTINUATIONS_GET_PARAMS_SCHEMA,
    CONTINUATIONS_RECONCILE_PARAMS_SCHEMA, ContinuationsGetParams, REQUESTS_ADMISSION_PARAMS_SCHEMA,
    REQUESTS_ADMISSIONS_PARAMS_SCHEMA, REQUESTS_SUBMIT_PARAMS_SCHEMA, RUNS_ADMIT_PARAMS_SCHEMA,
    RUNS_CONTINUE_PARAMS_SCHEMA, RUNS_RECOVER_PARAMS_SCHEMA, RequestsAdmissionParams, RequestsAdmissionsParams,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::{MethodSources, row};
use crate::callers::WorkspaceCallers;

/// The optional `runs.admit` fields this daemon takes (`hello.admitFields`).
const ADMIT_FIELDS: [&str; 5] = [
    "origin",
    "gitRef",
    "sensitiveVars",
    "protectedValues",
    "expectedGitRefObject",
];

/// What `hello.admitFields` lists: `ADMIT_FIELDS`, and `coordinator` (2.87, #1893) while the incubating
/// `coordinator` flag is on. The coordinator's gateway asks the same list before it sends the field, so a
/// daemon never receives a field it does not take.
pub fn admit_fields(collaboration: bool) -> Vec<&'static str> {
    let optional = [
        (takes_coordinator_field(), "coordinator"),
        (collaboration, "collaboration"),
    ];
    let taken = optional.into_iter().filter(|(taken, _)| *taken).map(|(_, name)| name);
    ADMIT_FIELDS.into_iter().chain(taken).collect()
}

/// A command as the client sent it, without what is the daemon's alone to read.
fn command<C: DeserializeOwned>(params: JsonObject) -> Result<C> {
    from_value(Json::Object(params)).map_err(OrreryError::foreign)
}

/// Takes a field of parsed params out of them.
fn take<T: DeserializeOwned>(params: &mut JsonObject, key: &str) -> Result<Option<T>> {
    params
        .shift_remove(key)
        .map(|value| from_value(value).map_err(OrreryError::foreign))
        .transpose()
}

fn object(params: Json) -> JsonObject {
    match params {
        Json::Object(params) => params,
        _ => JsonObject::new(),
    }
}

/// `requests.*`.
pub fn add_requests(table: &mut MethodTable, model: &Rc<RequestSubmissionModel>, callers: &WorkspaceCallers) {
    let source = (model.clone(), callers.clone());
    let own = source.clone();
    let submit = Method::json(&REQUESTS_SUBMIT_PARAMS_SCHEMA, move |params, call| {
        let (model, callers) = own.clone();
        async move {
            let mut params = object(params);
            let retry = RetryOptions {
                idempotency_key: take(&mut params, "idempotencyKey")?,
            };
            let result = model
                .submit(command(params)?, callers.submission(&call)?, Some(retry))
                .await?;
            Ok(to_value(&result))
        }
    });
    table.insert("requests.submit".to_owned(), submit);
    row!(
        table,
        with & REQUESTS_ADMISSION_PARAMS_SCHEMA,
        source,
        "requests.reconcile",
        |(model, callers), params, call| {
            let RequestsAdmissionParams { admission_id } = params;
            let authority = callers.submission(&call)?;
            model
                .reconcile(&admission_id, authority, call.execution_resume_authority)
                .await
        }
    );
    row!(
        table,
        with & REQUESTS_ADMISSION_PARAMS_SCHEMA,
        source,
        "requests.admission",
        |(model, callers), params, call| {
            let RequestsAdmissionParams { admission_id } = params;
            model.inspect(&admission_id, callers.submission(&call)?).await
        }
    );
    row!(
        table,
        with & REQUESTS_ADMISSIONS_PARAMS_SCHEMA,
        source,
        "requests.admissions",
        |(model, callers), RequestsAdmissionsParams {}, call| {
            let admissions = model.list(callers.submission(&call)?).await?;
            Ok(json!({ "admissions": admissions }))
        }
    );
}

/// `runs.admit`, `runs.recover` and `admissions.*`.
pub fn add_admissions(
    table: &mut MethodTable,
    model: &Rc<AdmissionRetryModel>,
    callers: &WorkspaceCallers,
    sources: &Rc<MethodSources>,
) {
    let source = (model.clone(), callers.clone());
    let own = (source.clone(), sources.clone());
    let admit = Method::json(&RUNS_ADMIT_PARAMS_SCHEMA, move |params, call| {
        let ((model, callers), sources) = own.clone();
        async move { admit(&model, &callers, &sources, object(params), call).await }
    });
    table.insert("runs.admit".to_owned(), admit);
    if model.supports_checkpoints() {
        let own = source.clone();
        let recover = Method::json(&RUNS_RECOVER_PARAMS_SCHEMA, move |params, call| {
            let (model, callers) = own.clone();
            async move { recover(&model, &callers, object(params), call).await }
        });
        table.insert("runs.recover".to_owned(), recover);
    }
    row!(
        table,
        with & ADMISSIONS_GET_PARAMS_SCHEMA,
        source,
        "admissions.get",
        |(model, callers), params, call| {
            let params: AdmissionsGetParams = params;
            let authorities = scoped(&callers, &call, params.expected_scope.as_ref()).await?;
            model.inspect(&params.operation_id, &*authorities).await
        }
    );
    row!(
        table,
        with & ADMISSIONS_FIND_PARAMS_SCHEMA,
        source,
        "admissions.find",
        |(model, callers), params, call| {
            let params: AdmissionsFindParams = params;
            let authorities = scoped(&callers, &call, params.expected_scope.as_ref()).await?;
            model.find(&params.idempotency_key, &*authorities).await
        }
    );
    row!(
        table,
        with & ADMISSIONS_FENCE_PARAMS_SCHEMA,
        source,
        "admissions.fence",
        |(model, callers), params, call| {
            let params: AdmissionsFenceParams = params;
            let authorities = scoped(&callers, &call, Some(&params.expected_scope)).await?;
            model
                .fence(&params.idempotency_key, &params.workflow_id, &*authorities)
                .await
        }
    );
    let maintenance = sources.maintenance.clone();
    let source = (model.clone(), callers.clone(), maintenance);
    row!(
        table,
        with & ADMISSIONS_RECONCILE_PARAMS_SCHEMA,
        source,
        "admissions.reconcile",
        |(model, callers, maintenance), params, call| {
            let params: AdmissionsReconcileParams = params;
            let authorities = scoped(&callers, &call, params.expected_scope.as_ref()).await?;
            let kind: Option<RetryOperationKind> = (params.kind)
                .map(|kind| from_value(to_value(&kind)).map_err(OrreryError::foreign))
                .transpose()?;
            let fence = new_admission_fence(maintenance.as_ref());
            model.reconcile(&params.operation_id, &*authorities, &fence, kind).await
        }
    );
}

/// The caller's authorities, once `expected` is found to name its own workspace and principal.
async fn scoped(
    callers: &WorkspaceCallers,
    call: &MethodContext,
    expected: Option<&AdmissionExpectedScope>,
) -> Result<Rc<dyn AdmissionAuthorities>> {
    let authorities = callers.admission(call)?;
    check_admission_scope(expected, &*authorities).await?;
    Ok(authorities)
}

async fn admit(
    model: &AdmissionRetryModel,
    callers: &WorkspaceCallers,
    sources: &MethodSources,
    mut params: JsonObject,
    call: MethodContext,
) -> Result<Json> {
    let retry = RetryOptions {
        idempotency_key: take(&mut params, "idempotencyKey")?,
    };
    let expected: Option<AdmissionExpectedScope> = take(&mut params, "expectedScope")?;
    let stated = take(&mut params, "coordinator")?;
    let group = take(&mut params, "collaboration")?;
    let mut command: DirectAdmissionCommand = command(params)?;
    let workspace_id = (sources.identity.as_ref()).map(|identity| identity.workspace_id.as_str());
    // A record of the coordinator the admission came through (#1893), never authority.
    command.coordinator = coordinator_to_record(stated.as_ref(), call.mutation_actor.as_ref(), workspace_id)?;
    // The parent's collaboration group the delegation bridge serves this run for (#376).
    let origin = command.origin.as_ref().map(|origin| origin.workspace_id.as_str());
    command.collaboration = collaboration_to_record(group, sources.bridges_collaboration(), workspace_id, origin)?;
    let authorities = scoped(callers, &call, expected.as_ref()).await?;
    let admitted = model.admit(&command, retry, authorities.direct().await?).await?;
    Ok(to_value(&admitted))
}

async fn recover(
    model: &AdmissionRetryModel,
    callers: &WorkspaceCallers,
    mut params: JsonObject,
    call: MethodContext,
) -> Result<Json> {
    let retry = RetryOptions {
        idempotency_key: take(&mut params, "idempotencyKey")?,
    };
    let expected: Option<AdmissionExpectedScope> = take(&mut params, "expectedScope")?;
    let authorities = scoped(callers, &call, expected.as_ref()).await?;
    let response = model.recover(&command(params)?, retry, &*authorities).await?;
    let RetryResult::Resolved {
        operation_id, result, ..
    } = &response
    else {
        return Ok(to_value(&response));
    };
    let mut answer = in_journal_order(result);
    if let Json::Object(answer) = &mut answer {
        answer.insert("operationId".to_owned(), Json::from(operation_id.as_str()));
    }
    Ok(answer)
}

/// A command and the key it is retried under.
#[derive(Deserialize)]
struct Keyed<C> {
    command: C,
    retry: RetryOptions,
}

/// `continuations.*`, and with `control` what makes and settles one.
pub fn add_continuations(
    table: &mut MethodTable,
    model: &Rc<ContinuationAdmissionModel>,
    callers: &WorkspaceCallers,
    control: bool,
) {
    let source = (model.clone(), callers.clone());
    row!(
        table,
        with & CONTINUATIONS_GET_PARAMS_SCHEMA,
        source,
        "continuations.get",
        |(model, callers), params, call| {
            let ContinuationsGetParams { continuation_id } = params;
            model.inspect(&continuation_id, callers.continuation(&call)?).await
        }
    );
    if !control {
        return;
    }
    row!(
        table,
        with & RUNS_CONTINUE_PARAMS_SCHEMA,
        source,
        "runs.continue",
        |(model, callers), params, call| {
            let Keyed { command, retry } = params;
            model.admit(command, retry, callers.continuation(&call)?).await
        }
    );
    row!(
        table,
        with & CONTINUATIONS_RECONCILE_PARAMS_SCHEMA,
        source,
        "continuations.reconcile",
        |(model, callers), params, call| {
            let ContinuationsGetParams { continuation_id } = params;
            model.reconcile(&continuation_id, callers.continuation(&call)?).await
        }
    );
}
