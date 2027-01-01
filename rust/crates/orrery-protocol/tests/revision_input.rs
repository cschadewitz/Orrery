//! From packages/protocol/test/revision-input.test.ts: the wire contract rejects caller authority,
//! note overloading and unbounded revision material.

use orrery_protocol::{INPUTS_REVISE_PARAMS_SCHEMA, REVISION_PAYLOAD_SCHEMA, REVISION_RECEIPT_SCHEMA};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn command() -> Value {
    json!({
        "target": {
            "runId": "run", "stepRunId": "step", "requestId": "input", "destinationId": "dest", "expectedRevision": "rev",
        },
        "actionId": "changes",
        "payload": { "kind": "text", "text": "Correction" },
    })
}

#[test]
fn parses_the_separate_action_and_retry_envelope() {
    let params = json!({ "command": command(), "retry": { "idempotencyKey": "intent" } });
    let parsed = INPUTS_REVISE_PARAMS_SCHEMA.safe_parse(&params).unwrap();
    assert_eq!(parsed["command"], command());
    for (field, value) in [
        ("note", json!("also change this")),
        ("principalId", json!("owner")),
        ("always", json!(true)),
    ] {
        let mut extra = command();
        extra[field] = value;
        let params = json!({ "command": extra, "retry": {} });
        assert!(!INPUTS_REVISE_PARAMS_SCHEMA.accepts(&params), "{field}");
    }
}

#[test]
fn counts_utf_8_bytes_rather_than_characters() {
    let long = json!({ "kind": "text", "text": "é".repeat(32769) });
    assert!(!REVISION_PAYLOAD_SCHEMA.accepts(&long));
    let long = json!({ "command": command(), "retry": { "idempotencyKey": "é".repeat(65) } });
    assert!(!INPUTS_REVISE_PARAMS_SCHEMA.accepts(&long));
}

#[test]
fn requires_the_server_attempt_and_current_revision_in_every_receipt() {
    let receipt = json!({ "revisionId": "rev", "target": command()["target"], "state": "pending" });
    assert!(!REVISION_RECEIPT_SCHEMA.accepts(&receipt));
}
