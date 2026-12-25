//! `hooks-refused-audit-2251.test.ts`: a run refused at a gate is audited with the gate that refused it
//! (#2251, from #1940). The `operation` record of a `runs.start` that ends `HOOK_REFUSED` names the gate
//! (a hook's id) and, when that gate failed, its fixed failure code. Never the refusal's message or a
//! reason a hook wrote.

use std::rc::Rc;

use orrery_auth::audit::{AuditTransport, MemoryAuditSink};
use orrery_auth::method::{Method, MethodContext, MethodTable};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::{Authorizer, AuthorizerOptions, Permission, RequestMeta, bind_principal};
use orrery_base::{ErrorCode, Json, OrreryError, json};
use orrery_js::json::to_value;
use orrery_protocol::generated::revision_input::JSON_SCHEMA;
use orrery_testkit::{assert_includes, local};

use crate::harness::{Runs, credential};

// Synthetic: a reason a hook wrote, which no audit record may keep.
const CANARY: &str = "SYNTHETIC-CANARY-HOOK2251-r7Tq3Wm8";

/// The audit line of a `runs.start` that ends with `error`, the only one there is.
fn audited(error: OrreryError) -> Json {
    local(async move {
        let audit = Rc::new(MemoryAuditSink::default());
        let authorizer = Authorizer::new(AuthorizerOptions {
            audit: Some(audit.clone()),
            ..AuthorizerOptions::new(Rc::new(Runs), OwnershipStore::in_memory())
        });
        let code = error.code().clone();
        let start = Method::json(&JSON_SCHEMA, move |_, _| {
            let error = error.clone();
            async move { Err(error) }
        });
        let table = authorizer.guard(&MethodTable::from([("runs.start".to_owned(), start)]));
        let alice = credential("alice", &[Permission::RunsStart]);
        let meta = RequestMeta::of(AuditTransport::Socket);
        let ctx = bind_principal(&MethodContext::default(), alice, meta);
        let answer = (table["runs.start"].handle)(json!({ "workflowId": "gated" }), ctx).await;
        assert_eq!(*answer.unwrap_err().code(), code);
        let records = audit.records.borrow();
        assert_eq!(records.len(), 1);
        to_value(&records[0])
    })
}

#[test]
fn names_the_hook_that_refused_the_run() {
    let message = format!("run.admit gate deny-friday refused the run: {CANARY}");
    let refusal = OrreryError::new(ErrorCode::HookRefused, message).with_details(json!({
        "gate": "deny-friday",
        "failed": false,
        "reason": CANARY,
        "workflowId": "gated",
    }));
    let line = audited(refusal);
    assert_includes(
        &line,
        json!({
            "event": "operation",
            "operation": "runs.start",
            "outcome": "failed",
            "code": "HOOK_REFUSED",
        }),
    );
    assert_eq!(line["target"], json!({ "workflowId": "gated", "gate": "deny-friday" }));
    assert!(!line.to_string().contains(CANARY));
}

#[test]
fn names_a_failed_gates_fixed_failure_code() {
    let message = "run.admit gate hooks failed (HOOK_GATE_THREW), which counts as a refusal";
    let refusal = OrreryError::new(ErrorCode::HookRefused, message).with_details(json!({
        "gate": "hooks",
        "failed": true,
        "failure": "HOOK_GATE_THREW",
    }));
    let line = audited(refusal);
    assert_includes(&line, json!({ "operation": "runs.start", "code": "HOOK_REFUSED" }));
    assert_eq!(
        line["target"],
        json!({ "workflowId": "gated", "gate": "hooks", "gateFailure": "HOOK_GATE_THREW" })
    );
}

#[test]
fn adds_nothing_for_any_other_failure() {
    let error = OrreryError::new(ErrorCode::NotSupported, "not here").with_details(json!({ "gate": "not-a-gate" }));
    let line = audited(error);
    assert_includes(&line, json!({ "operation": "runs.start", "code": "NOT_SUPPORTED" }));
    assert_eq!(line["target"], json!({ "workflowId": "gated" }));
}
