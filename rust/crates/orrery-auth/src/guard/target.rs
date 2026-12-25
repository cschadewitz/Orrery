//! What an audit record may name of a call.

use orrery_base::{ErrorCode, Json, OrreryError};

use crate::audit::{AuditTarget, cut, target_of};

/// The operator methods, whose ids sit deeper in their params than `target_of` looks.
const OPERATOR_COMMANDS: &[&str] = &[
    "operator.submitRequest",
    "operator.admitRun",
    "operator.admission",
    "operator.reconcileAdmission",
    "operator.cancel",
    "operator.answer",
    "operator.commandStatus",
    "operator.continueRun",
    "operator.continuation",
    "operator.reconcileContinuation",
    "operator.revise",
];

const RECEIPT_IDS: &[&str] = &[
    "operationId",
    "continuationId",
    "admissionId",
    "revisionId",
    "attemptId",
];

fn text<'a>(value: Option<&'a Json>, key: &str) -> Option<&'a str> {
    value?.get(key)?.as_str()
}

fn ids(out: &mut AuditTarget, value: Option<&Json>, keys: &[&str]) {
    for key in keys {
        if let Some(id) = text(value, key) {
            out.insert((*key).to_owned(), cut(id, 200));
        }
    }
}

/// Read fixed structural paths only. Retry keys, arbitrary payloads and caller actors never enter audit.
pub(super) fn operation_target(
    name: Option<&str>,
    params: Option<&Json>,
    result: Option<&Json>,
) -> Option<AuditTarget> {
    let name = name.unwrap_or_default();
    // An approved dashboard sign-in (#2018) is recorded by the credential it issued: never the code,
    // and never a token, which nothing here is handed.
    if name == "dashboard.signin.approve" {
        let issued = text(result, "credentialId").map(|id| ("credentialId", id));
        return target_of(None, issued.as_slice());
    }
    if !OPERATOR_COMMANDS.contains(&name) {
        // A call that made another run than the one it named says which.
        let made = text(result, "runId").filter(|run| !run.is_empty() && Some(*run) != text(params, "runId"));
        return target_of(params, made.map(|run| ("resultRunId", run)).as_slice());
    }
    let mut out = AuditTarget::new();
    let field = |value: Option<&'_ Json>, key: &str| value.and_then(|value| value.get(key)).cloned();
    let command = field(params, "command");
    let decision = field(params, "decision");
    let live = field(decision.as_ref(), "live");
    ids(
        &mut out,
        field(params, "target").as_ref(),
        &["workspaceId", "instanceId"],
    );
    ids(&mut out, params, &["runId", "operationId", "continuationId"]);
    ids(
        &mut out,
        command.as_ref(),
        &[
            "workflowId",
            "requestId",
            "workItemId",
            "runId",
            "actionId",
            "supersedesRevisionId",
        ],
    );
    ids(
        &mut out,
        field(command.as_ref(), "target").as_ref(),
        &["runId", "stepRunId", "requestId", "destinationId"],
    );
    ids(&mut out, field(command.as_ref(), "decision").as_ref(), &["requestId"]);
    ids(&mut out, decision.as_ref(), &["runId", "stepRunId", "requestId"]);
    ids(
        &mut out,
        live.as_ref(),
        &["runId", "stepRunId", "requestId", "sessionId", "turnId", "invocationId"],
    );
    if let Some(id) = text(live.as_ref(), "instanceId") {
        out.insert("liveInstanceId".to_owned(), cut(id, 200));
    }

    // Service receipts carry correlation IDs at the top level or in a resolved retry result.
    // Preserve a caller's target when a service returns a different resulting run/request.
    let resolved = result.and_then(|result| result.get("result"));
    ids(&mut out, result, RECEIPT_IDS);
    ids(&mut out, resolved, RECEIPT_IDS);
    for receipt in [result, resolved] {
        for (key, other) in [("runId", "resultRunId"), ("requestId", "resultRequestId")] {
            let Some(value) = text(receipt, key) else { continue };
            let taken = out.get(key).is_some_and(|held| !held.is_empty() && held != value);
            out.insert(if taken { other } else { key }.to_owned(), cut(value, 200));
        }
    }
    (!out.is_empty()).then_some(out)
}

/// A run refused at a gate (#2251, from #1940): `HOOK_REFUSED` names the gate that decided it (a
/// hook's id, `hooks` when the run's hooks could not be read, or a plugin gate's id) and, when that
/// gate failed, its fixed failure code. The audit record keeps both, as ids and codes only: never
/// the refusal's message or a reason a hook wrote.
pub(super) fn refused_gate_target(error: &OrreryError) -> Option<AuditTarget> {
    if !error.is(ErrorCode::HookRefused) {
        return None;
    }
    let mut out = AuditTarget::from([("gate".to_owned(), cut(error.detail("gate")?.as_str()?, 64))]);
    if let Some(failure) = error.detail("failure").and_then(Json::as_str) {
        out.insert("gateFailure".to_owned(), cut(failure, 64));
    }
    Some(out)
}
