//! What the operator's writes take and answer: packages/protocol/test/mcp-operator-mutation-contract.test.ts
//! and operator-preparation-contract.test.ts.

use orrery_js::json::Exotic;
use orrery_protocol::generated::*;
use orrery_schema::Schema;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const OPERATION_ID: &str = "retry_11111111-1111-4111-8111-111111111111";
const CONTINUATION_ID: &str = "ct_22222222-2222-4222-8222-222222222222";

/// `{ ...value, ...more }`
fn with(value: &Value, more: &Value) -> Value {
    let (Value::Object(value), Value::Object(more)) = (value, more) else {
        panic!("two objects")
    };
    let mut value = value.clone();
    value.extend(more.clone());
    Value::Object(value)
}

fn without(value: &Value, name: &str) -> Value {
    let mut value = value.clone();
    value.as_object_mut().unwrap().shift_remove(name).expect(name);
    value
}

fn target() -> Value {
    json!({
        "workspaceId": "11111111-1111-4111-8111-111111111111",
        "instanceId": "22222222-2222-4222-8222-222222222222",
    })
}

fn guards() -> Value {
    json!({
        "workflowId": "workflow",
        "workflowVersion": "1",
        "expectedWorkflowRevision": "digest",
        "expectedConfigGeneration": "generation",
    })
}

fn revision_target() -> Value {
    json!({
        "runId": "run",
        "stepRunId": "step",
        "requestId": "input",
        "destinationId": "destination",
        "expectedRevision": "revision",
    })
}

/// One call of every method, in the order of `OperatorMutationContracts`.
fn calls() -> Vec<(&'static str, Value)> {
    let retry = json!({ "idempotencyKey": "retained-intent" });
    let lookup = json!({ "target": target(), "operationId": OPERATION_ID });
    let continuation = json!({ "target": target(), "continuationId": CONTINUATION_ID });
    vec![
        (
            "operator.submitRequest",
            json!({
                "target": target(),
                "command": with(&json!({ "title": "Request", "body": "Work" }), &guards()),
                "retry": retry,
            }),
        ),
        (
            "operator.admitRun",
            json!({ "target": target(), "command": guards(), "retry": retry }),
        ),
        ("operator.admission", lookup.clone()),
        ("operator.reconcileAdmission", lookup),
        ("operator.cancel", json!({ "target": target(), "runId": "run" })),
        (
            "operator.answer",
            json!({
                "target": target(),
                "decision": {
                    "lifetime": "durable",
                    "runId": "run",
                    "stepRunId": "step",
                    "requestId": "input",
                    "optionId": "approve",
                    "resume": false,
                },
            }),
        ),
        (
            "operator.commandStatus",
            json!({ "target": target(), "command": "answer", "idempotencyKey": "retained-intent" }),
        ),
        (
            "operator.continueRun",
            json!({
                "target": target(),
                "command": { "runId": "run", "expectedBoundary": "opaque" },
                "retry": retry,
            }),
        ),
        ("operator.continuation", continuation.clone()),
        ("operator.reconcileContinuation", continuation),
        (
            "operator.revise",
            json!({
                "target": target(),
                "command": {
                    "target": revision_target(),
                    "actionId": "changes",
                    "payload": { "kind": "text", "text": "Correction" },
                },
                "retry": retry,
            }),
        ),
    ]
}

fn call(method: &str) -> Value {
    calls().into_iter().find(|(name, _)| *name == method).expect(method).1
}

fn params(method: &str) -> Schema {
    OPERATOR_MUTATION_CONTRACTS
        .get(&format!("{method}/params"))
        .expect(method)
}

fn result(method: &str) -> Schema {
    OPERATOR_MUTATION_CONTRACTS
        .get(&format!("{method}/result"))
        .expect(method)
}

/// A call of `operator.revise` with this payload, and its command.
fn revising(payload: &Value) -> (Value, Value) {
    let call = call("operator.revise");
    let command = with(&call["command"], &json!({ "payload": payload }));
    (with(&call, &json!({ "command": command })), command)
}

#[test]
fn keeps_a_requests_and_a_runs_retry_identity_and_makes_up_no_replay() {
    for (method, request) in [
        ("operator.submitRequest", true),
        ("operator.admitRun", false),
        ("operator.admission", true),
        ("operator.reconcileAdmission", true),
    ] {
        let mut accepted = json!({ "state": "accepted", "admissionId": "admission", "runId": "run" });
        if request {
            accepted["requestId"] = json!("request");
        }
        let receipt = json!({ "state": "resolved", "operationId": OPERATION_ID, "replayed": true, "result": accepted });
        let schema = result(method);
        assert_eq!(schema.safe_parse(&receipt).unwrap(), receipt, "{method}");
        assert!(!schema.accepts(&accepted), "{method}");
        assert!(!schema.accepts(&without(&receipt, "replayed")), "{method}");
        let progress = json!({ "state": "in-progress", "operationId": OPERATION_ID, "recovery": "inspect-or-retry" });
        let read = schema.safe_parse(&progress).unwrap();
        assert_eq!(read.get("replayed"), None, "{method}");
    }
}

#[test]
fn a_revisions_payload_is_bounded_in_depth_finite_and_not_empty() {
    let mut deep = json!("leaf");
    for _ in 0..40 {
        deep = json!({ "child": deep });
    }
    for payload in [
        json!({ "kind": "text", "text": "" }),
        json!({ "kind": "text", "text": "é".repeat(32_769) }),
        json!({ "kind": "values", "values": { "deep": deep } }),
        json!({ "kind": "values", "values": { "value": Exotic::Infinity.into_value() } }),
    ] {
        let (call, command) = revising(&payload);
        assert!(!REVISION_COMMAND_SCHEMA.accepts(&command));
        assert!(!params("operator.revise").accepts(&call));
    }
}

#[test]
fn a_continuations_and_a_revisions_receipt_refuse_a_field_they_do_not_know() {
    let continuation = json!({
        "operationId": "op",
        "continuationId": "ct",
        "runId": "run",
        "expectedBoundary": "guard",
        "state": "accepted",
    });
    let schema = result("operator.continuation");
    assert_eq!(schema.safe_parse(&continuation).unwrap(), continuation);
    assert!(!schema.accepts(&with(&continuation, &json!({ "secret": "PRIVATE" }))));

    let receipt = json!({
        "revisionId": "revision",
        "target": revision_target(),
        "state": "pending",
        "attemptId": "attempt",
        "currentRevisionId": "revision",
        "expectedRevision": "previous",
    });
    let resolved =
        |receipt: &Value| json!({ "state": "resolved", "operationId": "op", "replayed": true, "result": receipt });
    let schema = result("operator.revise");
    assert_eq!(schema.safe_parse(&resolved(&receipt)).unwrap(), resolved(&receipt));
    let leaking = with(&receipt, &json!({ "payload": "PRIVATE" }));
    assert!(!schema.accepts(&resolved(&leaking)));
}

#[test]
fn takes_each_methods_exact_envelope() {
    let methods: Vec<_> = calls().iter().map(|(method, _)| format!("{method}/params")).collect();
    let contracts: Vec<_> = OPERATOR_MUTATION_CONTRACTS
        .iter()
        .map(|(name, _)| name)
        .filter(|name| name.ends_with("/params"))
        .collect();
    assert_eq!(methods, contracts);
    for (method, call) in calls() {
        assert!(params(method).accepts(&call), "{method}");
        let spoofed = with(&call, &json!({ "principalId": "spoof" }));
        assert!(!params(method).accepts(&spoofed), "{method}");
        // It is not one of the reads.
        assert!(!OPERATOR_METHODS.contains(&method), "{method}");
    }
}

#[test]
fn bounds_a_retry_key_as_every_other_retry_does() {
    for (key, fits) in [
        ("a".repeat(128), true),
        ("a".repeat(129), false),
        ("é".repeat(64), true),
        ("é".repeat(65), false),
        (String::new(), false),
    ] {
        let call = with(
            &call("operator.admitRun"),
            &json!({ "retry": { "idempotencyKey": key } }),
        );
        assert_eq!(RETRY_KEY_SCHEMA.accepts(&json!(key)), fits, "{key}");
        assert_eq!(params("operator.admitRun").accepts(&call), fits, "{key}");
    }
}

#[test]
fn requires_the_retry_and_every_launch_guard() {
    let launch = params("operator.admitRun");
    assert!(!launch.accepts(&without(&call("operator.admitRun"), "retry")));
    let guards = guards();
    for field in guards.as_object().unwrap().keys() {
        assert!(
            !OPERATOR_DIRECT_COMMAND_SCHEMA.accepts(&without(&guards, field)),
            "{field}"
        );
    }
    assert_eq!(
        OPERATOR_DIRECT_COMMAND_SCHEMA.safe_parse(&guards).unwrap(),
        RUNS_START_PARAMS_SCHEMA.safe_parse(&guards).unwrap()
    );
    for extra in [json!({ "idempotencyKey": "nested" }), json!({ "actor": "spoof" })] {
        assert!(
            !OPERATOR_DIRECT_COMMAND_SCHEMA.accepts(&with(&guards, &extra)),
            "{extra}"
        );
    }
    // A Request's own variable is the daemon's to set.
    let request = with(&guards, &json!({ "title": "Request", "body": "Work" }));
    assert!(OPERATOR_REQUEST_COMMAND_SCHEMA.accepts(&request));
    let named = with(&request, &json!({ "vars": { "request": {} } }));
    assert!(!OPERATOR_REQUEST_COMMAND_SCHEMA.accepts(&named));
}

#[test]
fn checks_a_revisions_text_as_the_revision_command_does() {
    for (text, fits) in [
        (String::new(), false),
        ("é".repeat(32_768), true),
        ("é".repeat(32_769), false),
    ] {
        let (call, command) = revising(&json!({ "kind": "text", "text": text }));
        assert_eq!(REVISION_COMMAND_SCHEMA.accepts(&command), fits, "{}", text.len());
        assert_eq!(params("operator.revise").accepts(&call), fits, "{}", text.len());
    }
}

#[test]
fn keeps_a_requests_identities_and_not_what_a_failure_said() {
    let schema = result("operator.admission");
    let receipt = json!({
        "state": "resolved",
        "operationId": OPERATION_ID,
        "replayed": true,
        "result": {
            "state": "recoverable-failure",
            "admissionId": "admission",
            "requestId": "request",
            "failure": { "code": "RUN_STATE", "message": "private detail", "recovery": "reconcile" },
        },
    });
    let mut kept = receipt.clone();
    kept["result"]["failure"] = json!({ "code": "RUN_STATE", "recovery": "reconcile" });
    assert_eq!(schema.safe_parse(&receipt).unwrap(), kept);
    // A flat receipt, and one that names no Request.
    let flat = with(&receipt["result"], &json!({ "operationId": OPERATION_ID }));
    assert!(!schema.accepts(&flat));
    let mut nameless = receipt;
    nameless["result"]["requestId"] = json!("");
    assert!(!schema.accepts(&nameless));
    let raw = with(&call("operator.admission"), &json!({ "operationId": "raw-key" }));
    assert!(!params("operator.admission").accepts(&raw));
}

#[test]
fn an_answer_decides_and_nothing_more_and_a_live_one_names_its_owner() {
    let schema = params("operator.answer");
    let call = call("operator.answer");
    let deciding = |more: &Value| with(&call, &json!({ "decision": with(&call["decision"], more) }));
    assert!(schema.accepts(&deciding(&json!({}))));
    assert!(!schema.accepts(&deciding(&json!({ "resume": true }))));
    assert!(!schema.accepts(&deciding(&json!({ "always": { "decision": "allow" } }))));
    let live = json!({ "runId": "run", "stepRunId": "step", "requestId": "input" });
    assert!(!schema.accepts(&json!({
        "target": target(),
        "decision": { "lifetime": "live", "optionId": "allow", "live": live },
    })));
}

fn boundary() -> Value {
    json!({
        "target": revision_target(),
        "capability": {
            "actionId": "changes",
            "destinationNodeId": "agent",
            "composition": "replace-revision-slot",
            "payload": { "kind": "text", "maxBytes": 65_536 },
        },
        "destinationDescription": "Designated agent",
    })
}

fn projection() -> Value {
    let row = json!({
        "id": "input",
        "kind": "decision",
        "runId": "run",
        "stepRunId": "step",
        "requestId": "input",
        "options": [{ "id": "changes", "label": "Request changes" }],
    });
    let revision = json!({ "revisionActionId": "changes", "revisionState": "available", "revision": boundary() });
    json!({
        "params": { "target": target(), "collection": "inputs", "runId": "run" },
        "before": row,
        "after": with(&row, &revision),
        "declaredRevisionActionId": "changes",
    })
}

/// The projection with this in the part named.
fn projecting(part: &str, more: &Value) -> Value {
    let projection = projection();
    with(&projection, &json!({ part: with(&projection[part], more) }))
}

#[test]
fn takes_the_declared_revision_and_tells_unavailable_from_unsupported() {
    assert!(OPERATOR_BOUNDARY_PROJECTION_SCHEMA.accepts(&projection()));
    for state in ["unsupported", "unavailable"] {
        let mut projection = projecting("after", &json!({ "revisionState": state }));
        projection["after"] = without(&projection["after"], "revision");
        assert!(OPERATOR_BOUNDARY_PROJECTION_SCHEMA.accepts(&projection), "{state}");
    }
}

#[test]
fn refuses_a_row_that_is_not_the_one_it_was() {
    for field in ["id", "runId", "stepRunId", "requestId", "kind"] {
        let changed = projecting("after", &json!({ field: "different" }));
        assert!(!OPERATOR_BOUNDARY_PROJECTION_SCHEMA.accepts(&changed), "{field}");
    }
}

#[test]
fn refuses_what_contradicts_itself_or_was_not_declared() {
    let row_without = |field: &str| {
        let mut projection = projection();
        projection["after"] = without(&projection["after"], field);
        projection
    };
    let mut elsewhere = projection();
    elsewhere["after"]["revision"]["target"]["runId"] = json!("other");
    let mut any_run = projection();
    any_run["params"] = without(&any_run["params"], "runId");
    for (name, value) in [
        (
            "unavailable with a revision",
            projecting("after", &json!({ "revisionState": "unavailable" })),
        ),
        ("available without one", row_without("revision")),
        ("no action", row_without("revisionActionId")),
        (
            "another action declared",
            with(&projection(), &json!({ "declaredRevisionActionId": "other" })),
        ),
        ("none declared", without(&projection(), "declaredRevisionActionId")),
        ("no run asked for", any_run),
        (
            "another step asked for",
            projecting("params", &json!({ "stepRunId": "other" })),
        ),
        ("another run's guard", elsewhere),
        ("text of its own", projecting("after", &json!({ "text": "injected" }))),
    ] {
        assert!(!OPERATOR_BOUNDARY_PROJECTION_SCHEMA.accepts(&value), "{name}");
    }
}

#[test]
fn a_page_keeps_the_revision_it_was_given() {
    let page = json!({
        "target": target(),
        "items": [projection()["after"]],
        "asOf": "2026-10-03T00:00:00Z",
        "revision": "snapshot",
        "truncated": false,
        "restartRequired": false,
    });
    let read = OPERATOR_BOUNDARY_PAGE_RESULT_SCHEMA.safe_parse(&page).unwrap();
    assert_eq!(read["items"][0]["revision"]["target"], revision_target());
    assert_eq!(read["items"][0]["revisionActionId"], json!("changes"));
}
