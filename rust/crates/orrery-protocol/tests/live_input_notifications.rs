//! From packages/protocol/test/live-input-notifications.test.ts. `parseNotification` is the client's:
//! the table of schemas that it reads is what these cases ask.

use orrery_protocol::{
    INPUT_INVALIDATED, INPUT_INVALIDATED_PARAMS_SCHEMA, NOTIFICATION_METHODS, NOTIFICATION_PARAMS,
    SUBSCRIBE_PARAMS_SCHEMA,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn params() -> Value {
    json!({
        "subscriptionId": "subscription",
        "runId": "run",
        "target": {
            "instanceId": "boot",
            "sessionId": "session",
            "turnId": "turn",
            "invocationId": "invocation",
            "runId": "run",
            "stepRunId": "step",
            "requestId": "ask",
        },
        "at": "2026-10-02T00:00:00Z",
    })
}

/// The params of an `input.invalidated` notification as a client reads them.
fn received(params: &Value) -> Option<Value> {
    let schema = NOTIFICATION_PARAMS.get(INPUT_INVALIDATED).unwrap();
    schema.safe_parse(params).ok()
}

#[test]
fn parses_an_exact_ephemeral_invalidation_without_fabricating_a_durable_sequence() {
    assert!(NOTIFICATION_METHODS.contains(&INPUT_INVALIDATED));
    let subscribe = SUBSCRIBE_PARAMS_SCHEMA.safe_parse(&json!({ "methods": [INPUT_INVALIDATED] }));
    assert_eq!(subscribe.unwrap()["methods"], json!([INPUT_INVALIDATED]));
    assert_eq!(received(&params()), Some(params()));
    let mut numbered = params();
    numbered["seq"] = json!(99);
    let parsed = INPUT_INVALIDATED_PARAMS_SCHEMA.safe_parse(&numbered).unwrap();
    assert_eq!(parsed.get("seq"), None);
}

#[test]
fn rejects_mismatched_resource_scope_and_incomplete_callback_identities() {
    let mut other = params();
    other["runId"] = json!("other");
    assert_eq!(received(&other), None);
    let target = params()["target"].as_object().unwrap().clone();
    for key in target.keys() {
        let mut incomplete = params();
        incomplete["target"].as_object_mut().unwrap().remove(key);
        assert_eq!(received(&incomplete), None, "without {key}");
    }
}
