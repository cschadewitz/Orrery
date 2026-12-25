//! What the peer schemas accept and refuse: the rest of packages/core/test/peers-contract.test.ts
//! and peers-collaboration.test.ts.

use orrery_base::{Json, json};
use orrery_core::features::{FEATURES, FeatureContext, FeatureRegistry, FeatureStage};
use orrery_core::ids::{IdPrefix, new_id};
use orrery_core::peers::*;
use orrery_model::*;
use orrery_schema::{Parse as _, Schema};
use pretty_assertions::assert_eq;

const AT: &str = "2026-12-10T00:00:00.000Z";

fn scope() -> String {
    peer_run_scope_id("run_ROOT")
}
fn alice() -> String {
    peer_participant_id(&scope(), "step_ALICE")
}
fn bob() -> String {
    peer_participant_id(&scope(), "step_BOB")
}

/// `{ ...value, ...overrides }`
fn with(mut value: Json, overrides: Json) -> Json {
    let Json::Object(overrides) = overrides else {
        panic!("an object")
    };
    value.as_object_mut().unwrap().extend(overrides);
    value
}

fn participant() -> Json {
    json!({
        "participantId": alice(),
        "scopeId": scope(),
        "groups": ["build-team"],
        "binding": { "kind": "step", "runId": "run_ROOT", "delegationId": "step_ALICE", "nodeId": "api" },
        "label": "API",
        "ownerPrincipalId": "owner",
        "generation": 1,
        "attempt": { "stepRunId": "step_ALICE" },
        "can": ["discover", "send", "receive"],
        "deliveryMode": "tools",
        "steer": false,
        "inboxTurns": 1,
        "state": "registered",
        "registeredAt": AT,
    })
}

fn envelope() -> Json {
    json!({
        "v": 1,
        "messageId": new_id(IdPrefix::PeerMessage),
        "scopeId": scope(),
        "sender": { "participantId": alice(), "generation": 1 },
        "recipients": [bob()],
        "kind": "question",
        "priority": "normal",
        "intent": "inbox",
        "createdAt": AT,
        "expiresAt": "2026-12-10T01:00:00.000Z",
        "body": "Which port does the API listen on?",
        "artifactRefs": [],
        "idempotencyKey": "k1",
        "contentHash": "0".repeat(64),
        "provenance": {
            "workflowId": "wf", "workflowVersion": "1", "configurationGeneration": "g1", "group": "build-team",
        },
    })
}

/// The first issue: where, and what.
fn refusal(schema: &Schema, value: &Json) -> (String, String) {
    let error = schema.safe_parse(value).unwrap_err();
    (error.issues[0].dotted(), error.issues[0].message.clone())
}

#[test]
fn the_flag_is_registered_as_experimental_under_the_tracking_issue_and_off_by_default() {
    let registry = FeatureRegistry::new(FEATURES).unwrap();
    let flag = registry.get("peer-collaboration").unwrap();
    assert_eq!((flag.stage, flag.issue), (FeatureStage::Experimental, 1853));
    let enabled = |env: &[(&str, &str)]| {
        let read = |name: &str| (env.iter().find(|(key, _)| *key == name)).map(|(_, value)| (*value).to_owned());
        let context = FeatureContext {
            env: Some(&read),
            opt_ins: None,
        };
        registry.enabled("peer-collaboration", &context).unwrap()
    };
    assert!(!enabled(&[]));
    assert!(enabled(&[("ORRERY_EXPERIMENTAL", "peer-collaboration")]));
    assert!(!enabled(&[("ORRERY_INCUBATING", "peer-collaboration")]));
}

#[test]
fn an_id_is_its_prefix_and_a_ulid() {
    assert!(PEER_PARTICIPANT_ID_SCHEMA.accepts(&json!(alice())));
    assert!(PEER_MESSAGE_ID_SCHEMA.accepts(&json!(new_id(IdPrefix::PeerMessage))));
    assert!(!PEER_MESSAGE_ID_SCHEMA.accepts(&json!(new_id(IdPrefix::Run))));
    assert!(!PEER_PARTICIPANT_ID_SCHEMA.accepts(&json!("ppt_short")));
}

#[test]
fn parses_a_step_participant_and_refuses_one_with_no_group_or_a_generation_below_1() {
    assert_eq!(PeerParticipant::parse(&participant()).unwrap().generation, 1);
    for overrides in [
        json!({ "groups": [] }),
        json!({ "generation": 0 }),
        json!({ "groups": ["Build Team"] }),
    ] {
        assert!(!PEER_PARTICIPANT_SCHEMA.accepts(&with(participant(), overrides)));
    }
}

#[test]
fn accepts_a_valid_message() {
    assert!(PEER_ENVELOPE_SCHEMA.accepts(&envelope()));
    assert!(PEER_ENVELOPE_SCHEMA.accepts(&with(envelope(), json!({ "intent": "steer" }))));
}

#[test]
fn refuses_an_envelope_that_contradicts_itself_or_passes_a_ceiling() {
    let long = "é".repeat(PEER_LIMIT_CEILINGS.max_body_bytes as usize / 2 + 1);
    for (overrides, path, message) in [
        (
            json!({ "recipients": [bob(), bob()] }),
            "recipients",
            "a recipient is listed twice",
        ),
        (
            json!({ "recipients": [alice()] }),
            "recipients",
            "a participant cannot send to itself",
        ),
        (
            json!({ "recipients": [] }),
            "recipients",
            "Too small: expected array to have >=1 items",
        ),
        (
            json!({ "expiresAt": "2026-12-09T00:00:00.000Z" }),
            "expiresAt",
            "expiresAt must be a time after createdAt",
        ),
        (
            json!({ "expiresAt": "2026-12-12T00:00:00.000Z" }),
            "expiresAt",
            "the time to live is longer than any limit allows",
        ),
        (
            json!({ "body": long }),
            "body",
            "the body is larger than any limit allows",
        ),
        (
            json!({ "intent": "interrupt" }),
            "intent",
            r#"Invalid option: expected one of "inbox"|"steer""#,
        ),
        (
            json!({ "contentHash": "abc" }),
            "contentHash",
            "Invalid string: must match pattern /^[0-9a-f]{64}$/",
        ),
    ] {
        let refused = refusal(&PEER_ENVELOPE_SCHEMA, &with(envelope(), overrides));
        assert_eq!(refused, (path.to_owned(), message.to_owned()));
    }
    let mut reply = envelope();
    reply["inReplyTo"] = reply["messageId"].clone();
    let refused = refusal(&PEER_ENVELOPE_SCHEMA, &reply);
    assert_eq!(refused.1, "a message cannot reply to itself");
}

#[test]
fn limits_refuse_a_value_past_its_ceiling_a_0_where_0_means_nothing_and_an_unknown_key() {
    for (limits, accepted) in [
        (json!({ "ttlMs": PEER_LIMIT_CEILINGS.ttl_ms + 1 }), false),
        (json!({ "mailboxDepth": 0 }), false),
        (json!({ "inboxTurns": 0 }), true),
        (json!({ "maxBody": 1 }), false),
        (
            json!({ "inboxWaitDefaultMs": 200_000, "inboxWaitMaxMs": 100_000 }),
            false,
        ),
        (
            json!({ "inboxWaitDefaultMs": 100_000, "inboxWaitMaxMs": 100_000 }),
            true,
        ),
    ] {
        assert_eq!(PEER_LIMITS_SCHEMA.accepts(&limits), accepted, "{limits}");
    }
}

fn opened() -> Json {
    let scope = json!({ "kind": "run", "scopeId": scope(), "rootRunId": "run_ROOT" });
    json!({ "seq": 0, "at": AT, "type": "scope.opened", "version": 1, "scope": scope })
}
fn registered(overrides: Json) -> Json {
    let participant = with(participant(), overrides);
    json!({ "seq": 1, "at": AT, "type": "participant.registered", "participant": participant })
}

#[test]
fn parses_every_event_shape_the_contract_names() {
    for event in [opened(), registered(json!({}))] {
        assert_eq!(PEER_EVENT_SCHEMA.safe_parse(&event).unwrap(), event);
        assert_eq!(orrery_js::json::to_value(&PeerEvent::parse(&event).unwrap()), event);
    }
    let admitted = json!({
        "seq": 2, "at": AT, "type": "message.admitted", "envelope": envelope(),
        "deliveries": [{ "recipient": bob(), "seq": 0 }],
    });
    assert!(PEER_EVENT_SCHEMA.accepts(&admitted));
    assert!(!PEER_EVENT_SCHEMA.accepts(&json!({ "seq": 3, "at": AT, "type": "message.vanished" })));
    let principal = registered(json!({
        "binding": { "kind": "principal", "principalId": "casey", "threadId": "thr_01" }, "deliveryMode": "pull",
    }));
    assert!(PEER_EVENT_SCHEMA.accepts(&principal));
    // The reserved kinds parse too: `assert_peer_event_supported` is what refuses them.
    let workspace = json!({ "kind": "workspace", "scopeId": scope(), "workspaceId": "ws" });
    assert!(PEER_EVENT_SCHEMA.accepts(&with(opened(), json!({ "scope": workspace }))));
    let binding = json!({ "kind": "principal", "principalId": "coordinator" });
    assert!(PEER_EVENT_SCHEMA.accepts(&registered(json!({ "binding": binding }))));
}

#[test]
fn checks_every_journal_time_instead_of_trusting_it() {
    for refused in [
        with(opened(), json!({ "at": "Dec 10 2026" })),
        with(opened(), json!({ "at": "2026-12-10T00:00:00" })),
        registered(json!({ "registeredAt": "now" })),
    ] {
        assert!(!PEER_EVENT_SCHEMA.accepts(&refused), "{refused}");
    }
    assert!(!PEER_ENVELOPE_SCHEMA.accepts(&with(envelope(), json!({ "createdAt": "Dec 10 2026" }))));
}

#[test]
fn binds_an_operators_cancel_to_the_operator_and_a_senders_to_no_principal() {
    let cancel = json!({ "seq": 2, "at": AT, "type": "message.cancelled", "messageId": new_id(IdPrefix::PeerMessage) });
    for (by, accepted) in [
        (json!({ "by": "operator", "principalId": "ops" }), true),
        (json!({ "by": "operator" }), false),
        (json!({ "by": "sender" }), true),
        (json!({ "by": "sender", "principalId": "ops" }), false),
    ] {
        assert_eq!(
            PEER_EVENT_SCHEMA.accepts(&with(cancel.clone(), by.clone())),
            accepted,
            "{by}"
        );
    }
}

#[test]
fn bounds_what_an_agent_may_pass_to_a_tool_and_takes_no_sender() {
    let send = PEER_TOOL_ARGS.get("peer_send").unwrap();
    assert!(send.accepts(&json!({ "to": [bob()], "body": "hi" })));
    for refused in [
        json!({ "to": [bob()], "body": "hi", "from": alice() }),
        json!({ "to": [], "body": "hi" }),
        json!({ "to": ["anyone"], "body": "hi" }),
        json!({ "to": [bob()], "body": "x".repeat(PEER_LIMIT_CEILINGS.max_body_bytes as usize + 1) }),
    ] {
        assert!(!send.accepts(&refused));
    }
    let wait = PEER_TOOL_ARGS.get("inbox_wait").unwrap();
    assert!(!wait.accepts(&json!({ "timeout_ms": PEER_LIMIT_CEILINGS.inbox_wait_max_ms + 1 })));
}

#[test]
fn a_token_record_is_scoped_to_the_peer_tools_and_lives_no_longer_than_a_token() {
    let claims = json!({
        "tokenId": new_id(IdPrefix::PeerToken),
        "scope": "peer-tools",
        "scopeId": scope(),
        "participantId": alice(),
        "generation": 2,
        "stepRunId": "step_2",
        "issuedAt": AT,
        // Exactly the lifetime is allowed.
        "expiresAt": "2026-12-10T00:10:00.000Z",
        "secretDigest": "a".repeat(64),
    });
    for (changes, accepted) in [
        (json!({}), true),
        (json!({ "scope": "runs.read" }), false),
        (json!({ "secretDigest": "plain-secret" }), false),
        (json!({ "expiresAt": "2026-12-10T00:10:00.001Z" }), false),
        // Malformed: not ISO 8601, or no offset.
        (json!({ "issuedAt": "Dec 10 2026" }), false),
        (json!({ "expiresAt": "soon" }), false),
        (json!({ "issuedAt": "2026-12-10T00:00:00" }), false),
        // Reversed, and zero length.
        (
            json!({ "issuedAt": "2026-12-10T00:10:00.000Z", "expiresAt": AT }),
            false,
        ),
        (json!({ "expiresAt": AT }), false),
        // An offset is compared as the instant it names.
        (json!({ "issuedAt": "2026-12-10T01:00:00+01:00" }), true),
    ] {
        let record = with(claims.clone(), changes.clone());
        assert_eq!(PEER_TOKEN_CLAIMS_SCHEMA.accepts(&record), accepted, "{changes}");
    }
}

#[test]
fn parses_the_workspaces_ceiling_with_defaults_and_refuses_an_unknown_key_or_a_bad_group_name() {
    let config = PeerCollaborationConfig::parse(&json!({ "groups": { "build-team": {}, "reviewers": {} } }));
    assert_eq!(config.unwrap().groups["reviewers"].max_participants, 8);
    for refused in [
        json!({ "groups": { "Bad Name": {} } }),
        json!({ "groups": {}, "extra": 1 }),
        json!({ "groups": { "a": { "maxParticipants": 65 } } }),
    ] {
        assert!(!PEER_COLLABORATION_CONFIG_SCHEMA.accepts(&refused), "{refused}");
    }
}

#[test]
fn parses_a_nodes_selection() {
    let one = json!({ "group": "a", "can": ["send"] });
    assert_eq!(NODE_COLLABORATION_SCHEMA.safe_parse(&one).unwrap(), one);
    for (selection, accepted) in [
        (
            json!({ "group": ["a", "b"], "can": ["receive"], "inboxTurns": 3 }),
            true,
        ),
        (json!({ "group": "a", "can": [] }), false),
        (json!({ "group": "a", "can": ["shout"] }), false),
        (json!({ "group": "a", "can": ["send"], "inboxTurns": 4 }), false),
        (json!({ "group": "a", "can": ["send"], "sender": "x" }), false),
    ] {
        assert_eq!(NODE_COLLABORATION_SCHEMA.accepts(&selection), accepted, "{selection}");
    }
}
