//! From packages/protocol/test/continuation-admission.test.ts: continuation wire commands cannot
//! smuggle authority, live callbacks or standing grants.

use orrery_protocol::{RUNS_CONTINUE_PARAMS_SCHEMA, RUNS_CONTINUE_RESULT_SCHEMA};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn command() -> Value {
    json!({
        "runId": "run-fixture",
        "expectedBoundary": "issued-token",
        "decision": { "requestId": "input", "optionId": "go" },
    })
}

#[test]
fn validates_the_frozen_command_and_retry_pair_and_rejects_authority_and_live_target_fields() {
    let parsed = RUNS_CONTINUE_PARAMS_SCHEMA.safe_parse(&json!({ "command": command() }));
    assert_eq!(parsed.unwrap(), json!({ "command": command(), "retry": {} }));
    for (field, value) in [
        ("actor", json!({ "principalId": "owner" })),
        ("live", json!({})),
        ("always", json!(true)),
    ] {
        let mut extra = command();
        extra[field] = value.clone();
        let extra = json!({ "command": extra });
        assert!(!RUNS_CONTINUE_PARAMS_SCHEMA.accepts(&extra), "{extra}");
        let mut decided = command();
        decided["decision"][field] = value;
        let decided = json!({ "command": decided });
        assert!(!RUNS_CONTINUE_PARAMS_SCHEMA.accepts(&decided), "{decided}");
    }
    let long = json!({ "command": command(), "retry": { "idempotencyKey": "x".repeat(129) } });
    assert!(!RUNS_CONTINUE_PARAMS_SCHEMA.accepts(&long));
}

#[test]
fn keeps_admission_and_settlement_distinct_and_requires_safe_operation_correlation() {
    let pending = json!({ "state": "in-progress", "operationId": "retry-id", "recovery": "inspect-or-retry" });
    assert!(RUNS_CONTINUE_RESULT_SCHEMA.accepts(&pending));
    let response = json!({
        "state": "resolved",
        "operationId": "retry-id",
        "replayed": false,
        "result": {
            "operationId": "retry-id",
            "continuationId": "ct-id",
            "runId": "run-fixture",
            "expectedBoundary": "issued-token",
            "state": "accepted",
        },
    });
    assert!(RUNS_CONTINUE_RESULT_SCHEMA.accepts(&response));
    let mut running = response.clone();
    running["result"]["state"] = json!("running");
    assert!(!RUNS_CONTINUE_RESULT_SCHEMA.accepts(&running));
    let mut telling = response;
    telling["idempotencyKey"] = json!("secret-key");
    assert!(!RUNS_CONTINUE_RESULT_SCHEMA.accepts(&telling));
}
