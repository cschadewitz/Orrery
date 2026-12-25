//! packages/core/test/peers-contract.test.ts. What its schemas refuse is checked with the generated
//! schemas; the feature flag with the feature registry.

use orrery_base::{ErrorCode, Json, OrreryError, json};
use orrery_core::ids::{IdPrefix, new_id};
use orrery_core::peers::*;
use orrery_model::*;
use pretty_assertions::assert_eq;

fn scope() -> String {
    peer_run_scope_id("run_ROOT")
}
fn alice() -> String {
    peer_participant_id(&scope(), "step_ALICE")
}
fn bob() -> String {
    peer_participant_id(&scope(), "step_BOB")
}

const AT: &str = "2026-12-10T00:00:00.000Z";

fn participant(binding: Json, delivery_mode: &str) -> Json {
    json!({
        "participantId": alice(),
        "scopeId": scope(),
        "groups": ["build-team"],
        "binding": binding,
        "label": "API",
        "ownerPrincipalId": "owner",
        "generation": 1,
        "attempt": { "stepRunId": "step_ALICE" },
        "can": ["discover", "send", "receive"],
        "deliveryMode": delivery_mode,
        "steer": false,
        "inboxTurns": 1,
        "state": "registered",
        "registeredAt": AT,
    })
}
fn opened(scope: Json) -> PeerEvent {
    event(json!({ "seq": 0, "at": AT, "type": "scope.opened", "version": 1, "scope": scope }))
}
fn registered(participant: Json) -> PeerEvent {
    event(json!({ "seq": 1, "at": AT, "type": "participant.registered", "participant": participant }))
}
fn event(event: Json) -> PeerEvent {
    serde_json::from_value(event).unwrap()
}
fn run_scope() -> Json {
    json!({ "kind": "run", "scopeId": scope(), "rootRunId": "run_ROOT" })
}
fn step() -> Json {
    json!({ "kind": "step", "runId": "run_ROOT", "delegationId": "step_ALICE", "nodeId": "api" })
}

/// What `PeerParticipantIdSchema` and its siblings accept.
fn is_id(prefix: IdPrefix, id: &str) -> bool {
    let ulid = id.strip_prefix(prefix.as_str()).and_then(|rest| rest.strip_prefix('_'));
    ulid.is_some_and(|ulid| orrery_js::regexp!("^[0-9A-HJKMNP-TV-Z]{26}$", "").test(ulid))
}

#[test]
fn derives_one_stable_address_per_scope_and_delegation() {
    assert!(is_id(IdPrefix::PeerParticipant, &alice()));
    assert_eq!(peer_participant_id(&scope(), "step_ALICE"), alice());
    assert_ne!(
        peer_participant_id(&peer_run_scope_id("run_OTHER"), "step_ALICE"),
        alice()
    );
    assert_ne!(bridged_peer_participant_id(&scope(), "ws", &alice()), alice());
    assert!(is_id(IdPrefix::PeerMessage, &new_id(IdPrefix::PeerMessage)));
    assert!(!is_id(IdPrefix::PeerMessage, &new_id(IdPrefix::Run)));
    assert!(!is_id(IdPrefix::PeerParticipant, "ppt_short"));
}

#[test]
fn hashes_content_with_recipients_as_a_set_and_derives_a_key_per_participant_generation_and_call() {
    let (alice, bob) = (alice(), bob());
    let hash = |recipients: &[String], body: &str| {
        peer_content_hash(&PeerContent {
            recipients,
            kind: PeerMessageKind::Note,
            priority: PeerPriority::Normal,
            intent: PeerIntent::Inbox,
            body,
            artifact_refs: &[],
            in_reply_to: None,
            thread_id: None,
        })
    };
    assert_eq!(
        hash(&[alice.clone(), bob.clone()], "hi"),
        hash(&[bob.clone(), alice.clone()], "hi")
    );
    let one = std::slice::from_ref(&bob);
    assert_ne!(hash(one, "hi"), hash(one, "hi!"));
    let key =
        |generation: i64, call: &str, turn: Option<&str>| derived_peer_idempotency_key(&alice, generation, call, turn);
    assert_eq!(key(1, "call-1", None), key(1, "call-1", None));
    assert_ne!(key(2, "call-1", None), key(1, "call-1", None));
    // The same per-connection call id in another turn is another key, not a replay.
    assert_ne!(key(1, "1", Some("turn-a")), key(1, "1", Some("turn-b")));
    assert_eq!(key(1, "1", Some("turn-a")), key(1, "1", Some("turn-a")));
}

#[test]
fn counts_a_body_in_utf_8_bytes() {
    assert_eq!(peer_body_bytes("é"), 2);
}

fn input(limits: Json) -> PeerLimitsInput {
    serde_json::from_value(limits).unwrap()
}

#[test]
fn defaults_to_the_conservative_values_and_lets_a_node_only_lower_the_workspaces() {
    assert_eq!(resolve_peer_limits(None, None), PeerLimits::DEFAULTS);
    let limits = resolve_peer_limits(
        Some(&input(json!({ "mailboxDepth": 10 }))),
        Some(&input(json!({ "mailboxDepth": 100, "sendsPerMinute": 5 }))),
    );
    assert_eq!((limits.mailbox_depth, limits.sends_per_minute), (10, 5));
}

#[test]
fn shortens_the_default_wait_with_a_nodes_shorter_longest_wait() {
    let ten = input(json!({ "inboxWaitMaxMs": 10_000 }));
    assert_eq!(resolve_peer_limits(None, Some(&ten)).inbox_wait_default_ms, 10_000);
    let twenty = input(json!({ "inboxWaitMaxMs": 20_000 }));
    assert_eq!(resolve_peer_limits(Some(&twenty), None).inbox_wait_default_ms, 20_000);
}

#[test]
fn delivery_states_are_terminal_only_where_nothing_can_follow() {
    assert!(!is_terminal_peer_delivery(PeerDeliveryState::Received));
    assert!(is_terminal_peer_delivery(PeerDeliveryState::Acknowledged));
    assert!(!is_terminal_peer_delivery(PeerDeliveryState::Pending));
}

#[test]
fn accepts_the_implemented_kinds() {
    assert_peer_event_supported(&opened(run_scope())).unwrap();
    assert_peer_event_supported(&registered(participant(step(), "tools"))).unwrap();
}

#[test]
fn accepts_a_principal_participant_bound_to_a_coordinator_thread_receiving_by_pull_1890() {
    let binding = json!({ "kind": "principal", "principalId": "casey", "threadId": "thr_01" });
    assert_peer_event_supported(&registered(participant(binding, "pull"))).unwrap();
}

#[test]
fn parses_but_refuses_the_reserved_kinds_as_peer_unsupported() {
    let workspace = json!({ "kind": "workspace", "scopeId": scope(), "workspaceId": "ws" });
    let coordinator = json!({ "kind": "principal", "principalId": "coordinator" });
    for event in [opened(workspace), registered(participant(coordinator, "tools"))] {
        let error = assert_peer_event_supported(&event).unwrap_err();
        assert!(error.is(ErrorCode::PeerUnsupported), "{error:?}");
    }
}

#[test]
fn folds_with_the_applier_it_is_given_from_the_empty_state() {
    let events = [opened(run_scope()), registered(participant(step(), "tools"))];
    let seen = std::cell::RefCell::new(Vec::new());
    let empty = PeerScopeState::default();
    let state = fold_peer_events(
        |current, event| {
            seen.borrow_mut().push(event.seq());
            Ok(PeerScopeState {
                next_seq: event.seq() + 1,
                ..current.clone()
            })
        },
        &events,
        &empty,
    )
    .unwrap();
    assert_eq!(seen.into_inner(), [0, 1]);
    assert_eq!((state.next_seq, empty.next_seq), (2, 0));
}

#[test]
fn error_codes_are_orrery_error_codes_each_named_once() {
    for (i, code) in PEER_ERROR_CODES.iter().enumerate() {
        assert!(!PEER_ERROR_CODES[..i].contains(code), "{code:?} twice");
    }
    let error = OrreryError::new(ErrorCode::PeerLimit, "x").with_details(json!({ "limit": "mailboxDepth" }));
    assert!(is_peer_error_code(error.code()));
    assert!(!is_peer_error_code(&ErrorCode::RunState));
}

#[test]
fn a_token_lives_ten_minutes() {
    assert_eq!(PEER_TOKEN_TTL_MS, 10 * 60_000);
}

#[test]
fn names_five_tools() {
    let names: Vec<_> = PeerToolName::ALL.iter().map(|name| name.as_str()).collect();
    assert_eq!(
        names,
        ["peers_list", "peer_send", "inbox_read", "inbox_wait", "inbox_ack"]
    );
}
