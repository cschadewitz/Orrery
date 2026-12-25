//! What the operator schemas call, from packages/protocol/src/operator-boundary-projection.ts and
//! operator-sessions.ts.

use orrery_js::json::{Map, Value, stringify};
use orrery_js::string;
use orrery_schema::fields::{field, has, is_truthy, items, text};
use orrery_schema::{Function, RefineCtx};

use crate::live_sessions::live_steer_fits;

pub(super) static FUNCTIONS: &[Function] = &[
    Function::issues(
        "protocol/src/operator-boundary-projection.ts#OperatorBoundaryProjectionSchema",
        "3d1939cee7b8bc5a",
        check_projection,
    ),
    Function::issues(
        "protocol/src/operator-boundary-projection.ts#OperatorBoundaryRowSchema",
        "19deacae765cd7d5",
        check_row,
    ),
    Function::is(
        "protocol/src/operator-sessions.ts#OperatorControlSessionParamsSchema",
        "5a671970911a225f",
        |params| has(params, "text") != has(params, "control"),
    ),
    Function::is(
        "protocol/src/operator-sessions.ts#OperatorSessionTextSchema",
        "124541a4bccc5a62",
        live_steer_fits,
    ),
    Function::is(
        "protocol/src/operator-sessions.ts#OperatorSessionTextSchema.2",
        "9126a1b1050dc6f4",
        |text| !string::trim(text.as_str().unwrap_or_default()).is_empty(),
    ),
];

/// The fields that enrichment adds to a row.
const ADDITIONS: [&str; 5] = [
    "continuationState",
    "expectedBoundary",
    "revisionState",
    "revision",
    "revisionActionId",
];

/// Enrichment changes nothing of a row but [`ADDITIONS`], and the row is of the scope that was asked for.
fn check_projection(projection: &Value, ctx: &mut RefineCtx) {
    let part = |key| field(projection, key).unwrap_or(&Value::Null);
    let (params, before, after) = (part("params"), part("before"), part("after"));
    let action = field(projection, "declaredRevisionActionId");
    let run_id = field(params, "runId");
    let collection = text(params, "collection");
    let is_run = text(before, "kind") == "run";
    let same_run = is_truthy(params, "runId") && field(before, "runId") == run_id && field(after, "runId") == run_id;
    let narrowed = ["stepRunId", "requestId", "workflowId", "workflowVersion"];
    let narrowed = narrowed
        .into_iter()
        .map(|key| field(params, key).is_some_and(|value| field(before, key) != Some(value)));
    let revision = field(after, "revision").map(|revision| revision.pointer("/capability/actionId"));
    let wrong = [
        !same_run || !matches!(collection, "runs" | "inputs"),
        (collection == "runs") != is_run,
        is_run && field(before, "id") != run_id,
    ];
    let changed = [
        stringify(&without_additions(before)) != stringify(&without_additions(after)),
        field(after, "revisionActionId") != action,
        revision.is_some_and(|taken| taken != action),
    ];
    for _ in wrong.into_iter().chain(narrowed).chain(changed).filter(|wrong| *wrong) {
        ctx.add_message("Operator boundary changed row identity or declared scope");
    }
}

fn without_additions(row: &Value) -> Map<String, Value> {
    let fields = row.as_object().into_iter().flatten();
    fields
        .filter(|(key, _)| !ADDITIONS.contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

fn check_row(row: &Value, ctx: &mut RefineCtx) {
    let kind = text(row, "kind");
    let action = field(row, "revisionActionId");
    let revises = has(row, "revisionState") || is_truthy(row, "revisionActionId");
    let is_its_own = |revision: &Value| {
        let of = |key: &str| revision.pointer(&format!("/target/{key}"));
        of("runId") == field(row, "runId")
            && of("requestId") == field(row, "requestId")
            && field(row, "id") == field(row, "requestId")
            && of("stepRunId") == field(row, "stepRunId")
            && revision.pointer("/capability/actionId") == action
    };
    let offered = items(row, "options").iter().any(|option| field(option, "id") == action);
    let wrong = [
        (text(row, "continuationState") == "available") != has(row, "expectedBoundary"),
        (text(row, "revisionState") == "available") != has(row, "revision"),
        has(row, "continuationState") && kind != "run",
        revises && (kind != "decision" || is_truthy(row, "live")),
        field(row, "revision").is_some_and(|revision| !is_its_own(revision)),
        is_truthy(row, "revisionActionId") && !offered,
    ];
    for _ in wrong.into_iter().filter(|wrong| *wrong) {
        ctx.add_message("Inconsistent operator boundary projection");
    }
}
