//! `hooks-protocol-1938.test.ts` (protocol 2.130-2.131): `hook.ran` is withheld from older readers;
//! views, notes and the event carry ids and fixed codes, never a command or anything a hook wrote.

use orrery_base::{Json, json};
use orrery_model::{
    HOOK_DECISION_VALUES, HOOK_EVENTS, HOOK_RAN_DECISIONS, HOOK_RAN_EVENT_NAME_SCHEMA, HOOK_RAN_PAYLOAD_SCHEMA,
    ORRERY_EVENT_SCHEMA,
};
use orrery_protocol::event_support::EVENT_TYPES_SINCE;
use orrery_protocol::{
    HOOK_ASK_NOTE_SCHEMA, HOOK_VIEW_SCHEMA, HOOKS_CHANGED, HOOKS_CHANGED_PARAMS_SCHEMA, NOTIFICATION_METHODS,
    NOTIFICATION_PARAMS, PROTOCOL_VERSION, ProtocolVersion, event_type_readable,
};

use super::{accepts, with};

fn view() -> Json {
    json!({
        "hookRef": "workflow/build-app/notify",
        "hookId": "notify",
        "scope": "workflow",
        "source": "workflow/build-app",
        "workflowId": "build-app",
        "events": ["run.finished"],
        "handler": "command",
        "enabled": true,
        "counted": true,
        "trust": { "state": "untrusted", "reason": "program-changed" },
    })
}

fn ran() -> Json {
    json!({
        "hookRef": "daemon/notify",
        "hookId": "notify",
        "event": "step.finished",
        "deliveryId": "hd_01JFZ0000000000000000000AB",
        "stepRunId": "step-1",
        "handler": "command",
        "outcome": "timeout",
        "reasonCode": "timeout",
        "attempts": 5,
        "redelivery": true,
        "completion": "verified",
        "exitCode": null,
        "durationMs": 30_000,
    })
}

#[test]
fn a_hooks_run_is_withheld_from_2_77_and_2_130_readers() {
    const { assert!(PROTOCOL_VERSION.minor >= 131) };
    assert!(EVENT_TYPES_SINCE.contains(&("hook.ran", 2, 131)));
    let reads = |minor| event_type_readable("hook.ran", Some(&ProtocolVersion { major: 2, minor }));
    assert!(!event_type_readable("hook.ran", None));
    assert!(!reads(77));
    assert!(!reads(130));
    assert!(event_type_readable("hook.ran", Some(&PROTOCOL_VERSION)));
}

#[test]
fn a_hooks_run_in_the_run_log_drops_any_text_a_writer_adds() {
    let event = json!({
        "id": "evt-1",
        "seq": 4,
        "runId": "run-1",
        "at": "2026-12-11T00:00:00.000Z",
        "type": "hook.ran",
        "payload": with(&ran(), json!({ "message": "stderr-canary", "stdout": "stdout-canary" })),
    });
    assert_eq!(ORRERY_EVENT_SCHEMA.parse(&event).unwrap()["payload"], ran());
    for wrong in [
        json!({ "reasonCode": "it failed because of x" }),
        json!({ "deliveryId": "not-an-id" }),
    ] {
        assert!(!accepts(&HOOK_RAN_PAYLOAD_SCHEMA, &with(&ran(), wrong)));
    }
}

#[test]
fn a_hooks_run_has_the_names_and_decisions_of_the_hooks_contract() {
    assert_eq!(HOOK_RAN_DECISIONS, HOOK_DECISION_VALUES);
    for name in HOOK_EVENTS {
        assert!(accepts(&HOOK_RAN_EVENT_NAME_SCHEMA, &json!(name)), "{name}");
    }
}

#[test]
fn a_permission_decision_carries_the_hooks_that_made_it_stricter_to_ask_or_deny_only() {
    let decided = |decision: &str| {
        json!({
            "id": "evt-2",
            "seq": 5,
            "runId": "run-1",
            "at": "2026-12-11T00:00:00.000Z",
            "type": "agent.permission",
            "payload": {
                "stepRunId": "s",
                "sessionId": "x",
                "title": "Run tests",
                "decision": "ask",
                "rule": {
                    "basis": "rule",
                    "hooks": [{ "hookRef": "daemon/guard", "hookId": "guard", "decision": decision }],
                },
            },
        })
    };
    let asked = decided("ask");
    let parsed = ORRERY_EVENT_SCHEMA.parse(&asked).unwrap();
    assert_eq!(parsed["type"], "agent.permission");
    assert_eq!(parsed["payload"]["rule"]["hooks"], asked["payload"]["rule"]["hooks"]);
    assert!(!accepts(&ORRERY_EVENT_SCHEMA, &decided("allow")));
}

#[test]
fn a_view_has_no_room_for_a_command_an_address_or_hook_output() {
    assert_eq!(HOOK_VIEW_SCHEMA.parse(&view()).unwrap(), view());
    let outcome = json!({ "deliveryId": "d", "event": "run.finished", "state": "failed", "attempts": 1, "at": "t" });
    let last = |outcome: Json| with(&view(), json!({ "lastOutcome": outcome }));
    assert!(accepts(&HOOK_VIEW_SCHEMA, &last(outcome.clone())));
    for wrong in [
        with(&view(), json!({ "command": { "program": "/opt/x" } })),
        with(&view(), json!({ "url": "https://example.test" })),
        last(with(&outcome, json!({ "stderr": "x" }))),
    ] {
        assert!(!accepts(&HOOK_VIEW_SCHEMA, &wrong), "{wrong}");
    }
}

#[test]
fn a_permission_ask_notes_the_hooks_behind_it_by_reference_and_id_only() {
    let note = json!({ "hooks": [{ "hookRef": "daemon/guard", "hookId": "guard", "decision": "ask" }] });
    assert_eq!(HOOK_ASK_NOTE_SCHEMA.parse(&note).unwrap(), note);
    assert!(!accepts(
        &HOOK_ASK_NOTE_SCHEMA,
        &with(&note, json!({ "reason": "because" }))
    ));
    assert!(!accepts(&HOOK_ASK_NOTE_SCHEMA, &json!({ "hooks": [] })));
}

#[test]
fn a_change_is_a_store_wide_invalidation_that_names_no_hook() {
    assert!(NOTIFICATION_METHODS.contains(&HOOKS_CHANGED));
    let schema = NOTIFICATION_PARAMS.get(HOOKS_CHANGED).unwrap();
    assert!(schema.is(&HOOKS_CHANGED_PARAMS_SCHEMA));
    let params = json!({ "subscriptionId": "sub-1", "at": "t" });
    assert_eq!(schema.parse(&params).unwrap(), params);
}
