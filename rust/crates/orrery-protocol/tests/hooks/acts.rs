//! `hooks-protocol-1944.test.ts` (protocol 2.132-2.134): the owner's hook acts on the wire. Strict
//! schemas: a test result and a delivery view hold ids, codes and numbers, never anything a hook wrote.

use orrery_base::{Json, json};
use orrery_js::json::{from_value, to_value};
use orrery_protocol::{
    HOOK_ACT_METHODS, HOOK_DELIVERY_VIEW_SCHEMA, HOOK_ERROR_CODES, HOOKS_DELIVERIES_LIST_PARAMS_SCHEMA,
    HOOKS_TEST_PARAMS_SCHEMA, HOOKS_TEST_RESULT_SCHEMA, HOOKS_TRUST_PARAMS_SCHEMA, HOOKS_TRUST_RESULT_SCHEMA,
    HookDeliveryView, HooksTestResult, PROTOCOL_VERSION, ProtocolVersion, hook_delivery_for_reader,
    hooks_test_for_reader, is_compatible,
};

use super::{accepts, with};

#[test]
fn the_acts_and_their_codes_are_named() {
    assert!(is_compatible(
        &ProtocolVersion { major: 2, minor: 135 },
        &PROTOCOL_VERSION
    ));
    assert_eq!(
        HOOK_ACT_METHODS,
        ["hooks.trust", "hooks.revoke", "hooks.test", "hooks.deliveries.retry"]
    );
    assert_eq!(HOOK_ERROR_CODES, ["HOOK_UNTRUSTED", "HOOK_REFUSED", "HOOK_BLOCKED"]);
}

#[test]
fn trusts_only_named_digests_and_a_review_answer_trusts_nothing() {
    let hook = json!({ "hookRef": "daemon/notify" });
    assert!(accepts(&HOOKS_TRUST_PARAMS_SCHEMA, &hook));
    let unnamed = with(&hook, json!({ "reviewed": { "definitionDigest": "nope" } }));
    assert!(!accepts(&HOOKS_TRUST_PARAMS_SCHEMA, &unnamed));
    let digest = format!("sha256:{}", "a".repeat(64));
    let review = json!({
        "trusted": false,
        "review": { "hookRef": "daemon/notify", "definitionDigest": digest },
        "asOf": "t",
    });
    let answer = HOOKS_TRUST_RESULT_SCHEMA.parse(&review).unwrap();
    assert_eq!(answer["trusted"], json!(false));
}

#[test]
fn tests_against_exactly_one_of_a_fixture_and_a_recorded_event() {
    let event = |name: &str| json!({ "version": 1, "name": name, "at": "2026-12-11T00:00:00.000Z", "payload": {} });
    let fixture = |name: &str| json!({ "fixture": { "event": event(name) } });
    let recorded = json!({ "recorded": { "runId": "r", "seq": 3 } });
    let takes = |more: Json| {
        accepts(
            &HOOKS_TEST_PARAMS_SCHEMA,
            &with(&json!({ "hookRef": "daemon/notify" }), more),
        )
    };
    assert!(takes(fixture("daemon.started")));
    assert!(takes(recorded.clone()));
    assert!(!takes(json!({})));
    assert!(!takes(with(&fixture("daemon.started"), recorded)));
    // A fixture is a version 1 lifecycle event: an unknown event is refused at the wire.
    assert!(!takes(fixture("x")));
}

#[test]
fn a_result_or_a_delivery_has_no_room_for_what_a_hook_wrote() {
    let result = json!({
        "hookRef": "daemon/notify",
        "deliveryId": "hd_01JFZ0000000000000000000AB",
        "event": "tool.pre",
        "matched": true,
        "outcome": "ok",
        "decision": "deny",
        "completion": "verified",
        "exitCode": 2,
        "durationMs": 3,
        "asOf": "t",
    });
    assert!(accepts(&HOOKS_TEST_RESULT_SCHEMA, &result));
    for extra in ["stderr", "stdout", "reason", "context"] {
        let wrong = with(&result, json!({ extra: "x" }));
        assert!(!accepts(&HOOKS_TEST_RESULT_SCHEMA, &wrong), "{extra}");
    }
    let delivery = json!({
        "deliveryId": "hd_01JFZ0000000000000000000AB",
        "hookRef": "daemon/notify",
        "hookId": "notify",
        "event": "run.finished",
        "source": "run",
        "state": "failed",
        "attempts": 1,
        "openedAt": "t",
        "updatedAt": "t",
    });
    assert!(accepts(&HOOK_DELIVERY_VIEW_SCHEMA, &delivery));
    let whole = with(&delivery, json!({ "lifecycle": {} }));
    assert!(!accepts(&HOOK_DELIVERY_VIEW_SCHEMA, &whole));
    assert!(!accepts(&HOOKS_DELIVERIES_LIST_PARAMS_SCHEMA, &json!({ "limit": 501 })));
}

/// #2073.
#[test]
fn names_the_windows_route_and_its_assurance_only_to_a_client_that_asks_with_assurance() {
    let result = json!({
        "hookRef": "daemon/notify",
        "deliveryId": "hd_1",
        "event": "daemon.started",
        "matched": true,
        "outcome": "ok",
        "completion": "observed",
        "containment": "job-object",
        "assurance": "job",
        "exitCode": 0,
        "durationMs": 1,
        "asOf": "t",
    });
    assert!(accepts(&HOOKS_TEST_RESULT_SCHEMA, &result));
    let sent = |result: &Json, assurance| {
        let result: HooksTestResult = from_value(result.clone()).unwrap();
        to_value(&hooks_test_for_reader(result, assurance))
    };
    assert_eq!(sent(&result, true), result);
    let mut without = result.clone();
    let fields = without.as_object_mut().unwrap();
    fields.shift_remove("containment");
    fields.shift_remove("assurance");
    assert_eq!(without["completion"], json!("observed"));
    assert_eq!(sent(&result, false), without);
    let linux = with(&without, json!({ "containment": "cgroup" }));
    assert_eq!(sent(&linux, false), linux);

    let event = json!({ "version": 1, "name": "daemon.started", "at": "2026-12-11T00:00:00.000Z", "payload": {} });
    let ask = json!({ "hookRef": "daemon/notify", "fixture": { "event": event } });
    let asks = |assurance: Json| {
        accepts(
            &HOOKS_TEST_PARAMS_SCHEMA,
            &with(&ask, json!({ "assurance": assurance })),
        )
    };
    assert!(asks(json!(true)));
    assert!(!asks(json!("job")));
    assert!(!asks(json!(false)));
}

/// #2073.
#[test]
fn sends_a_deliverys_assurance_only_to_a_client_that_asks_with_assurance() {
    let delivery = json!({
        "deliveryId": "hd_1",
        "hookRef": "daemon/notify",
        "hookId": "notify",
        "event": "daemon.started",
        "source": "daemon",
        "state": "succeeded",
        "attempts": 1,
        "openedAt": "t",
        "updatedAt": "t",
        "completion": "observed",
        "assurance": "job",
    });
    assert!(accepts(&HOOK_DELIVERY_VIEW_SCHEMA, &delivery));
    let sent = |assurance| {
        let delivery: HookDeliveryView = from_value(delivery.clone()).unwrap();
        to_value(&hook_delivery_for_reader(delivery, assurance))
    };
    assert_eq!(sent(true), delivery);
    let mut without = delivery.clone();
    without.as_object_mut().unwrap().shift_remove("assurance");
    assert_eq!(sent(false), without);
    assert!(accepts(
        &HOOKS_DELIVERIES_LIST_PARAMS_SCHEMA,
        &json!({ "assurance": true })
    ));
}
