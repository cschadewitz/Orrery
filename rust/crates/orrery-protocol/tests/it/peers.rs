//! Peer collaboration's wire shapes (#1853, ADR 0013): the views, their bounds, and `peers.changed`. From
//! packages/protocol/test/peers.test.ts.

use orrery_model::PEER_ERROR_CODES;
use orrery_protocol::event_support::EVENT_TYPES_SINCE;
use orrery_protocol::generated::peers::{
    PEER_CONTROL_METHODS, PEER_MESSAGE_SUMMARY_VIEW_SCHEMA, PEER_MESSAGE_VIEW_SCHEMA, PEER_PARTICIPANT_VIEW_SCHEMA,
    PEER_READ_METHODS, PEER_WIRE_ERROR_CODES, PEERS_CHANGED, PEERS_MESSAGES_LIST_PARAMS_SCHEMA,
    PEERS_TOOL_CALL_PARAMS_SCHEMA,
};
use orrery_protocol::generated::subscriptions::{NOTIFICATION_METHODS, NOTIFICATION_PARAMS};
use orrery_protocol::{ProtocolVersion, event_type_readable};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

/// The id with this prefix and one letter for the rest.
fn id(prefix: &str, letter: &str) -> String {
    format!("{prefix}_{}", letter.repeat(26))
}

/// `value` with these fields too.
fn with(mut value: Value, more: Value) -> Value {
    let fields = value.as_object_mut().expect("an object");
    fields.extend(more.as_object().expect("an object").clone());
    value
}

fn summary() -> Value {
    json!({
        "messageId": id("msg", "B"),
        "sender": { "participantId": id("ppt", "A"), "generation": 1 },
        "kind": "question",
        "priority": "normal",
        "intent": "inbox",
        "createdAt": "2026-12-10T00:00:00.000Z",
        "expiresAt": "2026-12-10T01:00:00.000Z",
        "bodyBytes": 12,
        "artifactRefCount": 0,
        "group": "build-team",
        "deliveries": [{
            "recipient": id("ppt", "C"),
            "seq": 0,
            "state": "pending",
            "attempts": 0,
            "updatedAt": "2026-12-10T00:00:00.000Z",
        }],
    })
}

#[test]
fn a_participant_whose_queue_this_daemon_cannot_know_reads_as_null_not_0() {
    let view = json!({
        "participantId": id("ppt", "A"),
        "label": "API",
        "groups": ["build-team"],
        "runId": "run_1",
        "nodeId": "api",
        "stepRunId": "step_1",
        "generation": 1,
        "deliveryMode": "checkpoint",
        "presence": "unknown",
        "state": "registered",
        "steer": false,
        "queueDepth": null,
        "oldestPendingAt": null,
    });
    assert_eq!(PEER_PARTICIPANT_VIEW_SCHEMA.parse(&view).unwrap(), view);
}

#[test]
fn the_body_is_kept_out_of_a_summary_and_in_the_full_view() {
    let secret = with(summary(), json!({ "body": "secret" }));
    assert_eq!(PEER_MESSAGE_SUMMARY_VIEW_SCHEMA.parse(&secret).unwrap(), summary());
    let whole = with(summary(), json!({ "body": "hi", "artifactRefs": [] }));
    assert_eq!(PEER_MESSAGE_VIEW_SCHEMA.parse(&whole).unwrap()["body"], "hi");
}

#[test]
fn list_params_are_bounded_and_refuse_unknown_fields() {
    let list = &PEERS_MESSAGES_LIST_PARAMS_SCHEMA;
    assert!(list.accepts(&json!({ "runId": "run_1", "limit": 50 })));
    assert!(!list.accepts(&json!({ "runId": "run_1", "limit": 1000 })));
    assert!(!list.accepts(&json!({ "runId": "run_1", "body": true })));
}

#[test]
fn the_shims_tool_call_takes_no_participant_because_the_token_names_it() {
    let call = &PEERS_TOOL_CALL_PARAMS_SCHEMA;
    let send = json!({ "tool": "peer_send", "callId": "c1", "arguments": {} });
    assert!(call.accepts(&send));
    assert!(!call.accepts(&with(send.clone(), json!({ "participantId": id("ppt", "A") }))));
    assert!(!call.accepts(&with(send, json!({ "tool": "runs.list" }))));
}

/// What a client reads of a `peers.changed` with these fields, beside its subscription and its run.
fn changed(fields: Value) -> Option<Value> {
    let params = with(json!({ "subscriptionId": "s", "runId": "r" }), fields);
    NOTIFICATION_PARAMS.get(PEERS_CHANGED).unwrap().safe_parse(&params).ok()
}

#[test]
fn peers_changed_is_registered_at_2_100_and_every_peer_method_is_under_peers() {
    const DELIVERED: &str = "agent.peer.delivered";
    assert!(NOTIFICATION_METHODS.contains(&PEERS_CHANGED));
    let since: Vec<_> = EVENT_TYPES_SINCE
        .iter()
        .filter(|(name, ..)| *name == DELIVERED)
        .collect();
    assert_eq!(since, [&(DELIVERED, 2, 100)]);
    assert!(!event_type_readable(
        DELIVERED,
        Some(&ProtocolVersion { major: 2, minor: 99 })
    ));
    assert_eq!(
        changed(json!({ "mailboxSeq": 3 })),
        Some(json!({ "subscriptionId": "s", "runId": "r", "mailboxSeq": 3 }))
    );
    // The mailbox's sequence is never a run's `seq`, which a resuming client takes as its cursor.
    assert_eq!(changed(json!({ "seq": 3 })), None);
    let mut methods = PEER_READ_METHODS.iter().chain(PEER_CONTROL_METHODS);
    assert!(methods.all(|method| method.starts_with("peers.")));
}

/// Presence-only changes (2.166, #2254).
#[test]
fn peers_changed_carries_an_optional_reason_and_one_with_a_later_reason_still_parses() {
    // A value a later minor adds is kept, so the client can read it as "re-read everything".
    for reason in ["presence", "later"] {
        assert_eq!(
            changed(json!({ "mailboxSeq": 3, "reason": reason })),
            Some(json!({ "subscriptionId": "s", "runId": "r", "mailboxSeq": 3, "reason": reason }))
        );
    }
    assert_eq!(changed(json!({ "mailboxSeq": 3, "reason": "x".repeat(65) })), None);
}

/// Peer refusals on the wire (2.101).
#[test]
fn the_wires_refusals_are_cores_peer_codes_and_only_those() {
    assert_eq!(PEER_WIRE_ERROR_CODES, PEER_ERROR_CODES);
    assert!(PEER_WIRE_ERROR_CODES.contains(&"PEER_NOT_FOUND"));
    assert!(PEER_WIRE_ERROR_CODES.contains(&"PEER_STATE"));
}
