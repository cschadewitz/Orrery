//! packages/core/test/peers-reducer.test.ts. The random sequences are compared with the TypeScript
//! event by event in `peers_vectors`.

use orrery_base::{ErrorCode, Json, Result, json};
use orrery_core::ids::{IdPrefix, keyed_id};
use orrery_core::peers::*;
use orrery_model::*;
use pretty_assertions::assert_eq;

const T0: i64 = 1_796_860_800_000;
const DAY: i64 = 24 * 60 * 60_000;

fn iso(offset: i64) -> String {
    orrery_base::iso_from_ms(T0 + offset)
}
fn scope() -> String {
    peer_run_scope_id("run_ROOT")
}
fn pid(name: &str) -> String {
    peer_participant_id(&scope(), &format!("step_{name}"))
}
fn msg(n: i64) -> String {
    keyed_id(IdPrefix::PeerMessage, &["test", &n.to_string()])
}
fn claim_id(n: i64) -> String {
    keyed_id(IdPrefix::PeerClaim, &["test", &n.to_string()])
}

/// `{ ...base, ...over }`.
fn with(mut base: Json, over: Json) -> Json {
    if let (Json::Object(base), Json::Object(over)) = (&mut base, over) {
        base.extend(over);
    }
    base
}

fn limits(input: Json) -> PeerLimits {
    resolve_peer_limits(Some(&serde_json::from_value(input).unwrap()), None)
}

struct Journal {
    state: PeerScopeState,
    events: Vec<PeerEvent>,
    limits: PeerLimits,
}

impl Journal {
    fn new(limits: PeerLimits) -> Self {
        Journal {
            state: PeerScopeState::default(),
            events: Vec::new(),
            limits,
        }
    }
    /// The event as its writer proposes it: the next seq, and an admission records the retention in
    /// force.
    fn event(&self, draft: Json) -> PeerEvent {
        let mut event = with(json!({ "seq": self.state.next_seq }), draft);
        if event["type"] == "message.admitted" && event.get("idempotencyRetentionMs").is_none() {
            event["idempotencyRetentionMs"] = json!(self.limits.idempotency_retention_ms);
        }
        serde_json::from_value(event).unwrap()
    }
    fn attempt(&self, draft: Json) -> Result<PeerScopeState> {
        apply_peer_event(&self.state, &self.event(draft), Some(&self.limits))
    }
    #[track_caller]
    fn add(&mut self, draft: Json) -> &mut Self {
        let event = self.event(draft);
        self.state = apply_peer_event(&self.state, &event, Some(&self.limits)).unwrap();
        self.events.push(event);
        self
    }
    #[track_caller]
    fn refused(&self, draft: Json) -> &'static str {
        let error = self.attempt(draft).unwrap_err();
        assert!(is_peer_error_code(error.code()), "{error:?}");
        PEER_ERROR_CODES
            .iter()
            .find(|code| **code == error.code().as_str())
            .unwrap()
    }
    fn delivery(&self, n: i64, recipient: &str) -> &PeerDelivery {
        &self.state.messages[&msg(n)].deliveries[recipient]
    }
    /// Admit message `n`, numbering each recipient's sequence from the state.
    #[track_caller]
    fn send(&mut self, n: i64, from: &str, to: &[&str], at: i64, over: Json) -> &mut Self {
        let seqs: Vec<i64> = to
            .iter()
            .map(|id| self.state.next_recipient_seq.get(*id).copied().unwrap_or(0))
            .collect();
        self.add(admit(n, from, to, at, over, &seqs))
    }
}

fn opened() -> Json {
    json!({
        "type": "scope.opened", "at": iso(0), "version": 1,
        "scope": { "kind": "run", "scopeId": scope(), "rootRunId": "run_ROOT" },
    })
}
fn register(id: &str, over: Json) -> Json {
    let participant = json!({
        "participantId": id,
        "scopeId": scope(),
        "groups": ["team"],
        "binding": { "kind": "step", "runId": "run_ROOT", "delegationId": format!("d_{id}"), "nodeId": "node" },
        "label": &id[id.len() - 4..],
        "ownerPrincipalId": "owner",
        "generation": 1,
        "attempt": { "stepRunId": format!("s_{id}") },
        "can": ["discover", "send", "receive"],
        "deliveryMode": "tools",
        "steer": false,
        "inboxTurns": 1,
        "state": "registered",
        "registeredAt": iso(0),
    });
    json!({ "type": "participant.registered", "at": iso(0), "participant": with(participant, over) })
}
fn hash(n: i64) -> String {
    format!("{n:0>64}")
}
fn admit(n: i64, from: &str, to: &[&str], at: i64, over: Json, seqs: &[i64]) -> Json {
    let envelope = json!({
        "v": 1,
        "messageId": msg(n),
        "scopeId": scope(),
        "sender": { "participantId": from, "generation": 1 },
        "recipients": to,
        "kind": "note",
        "priority": "normal",
        "intent": "inbox",
        "createdAt": iso(at),
        "expiresAt": iso(at + 60 * 60_000),
        "body": format!("body {n}"),
        "artifactRefs": [],
        "idempotencyKey": format!("key-{n}"),
        "contentHash": hash(n),
        "provenance": { "workflowId": "wf", "workflowVersion": "1", "configurationGeneration": "g1", "group": "team" },
    });
    let deliveries: Vec<_> = to
        .iter()
        .enumerate()
        .map(|(i, id)| json!({ "recipient": id, "seq": seqs.get(i).copied().unwrap_or(0) }))
        .collect();
    json!({ "type": "message.admitted", "at": iso(at), "envelope": with(envelope, over), "deliveries": deliveries })
}
fn claim_at(recipient: &str, ids: &[i64], c: i64, at: i64, generation: i64) -> Json {
    json!({
        "type": "message.claimed", "at": iso(at), "recipient": recipient, "generation": generation,
        "claimId": claim_id(c), "via": "tools", "messageIds": ids.iter().map(|n| msg(*n)).collect::<Vec<_>>(),
        "deadline": iso(at + 120_000),
    })
}
fn claim(recipient: &str, ids: &[i64], c: i64) -> Json {
    claim_at(recipient, ids, c, 2_000, 1)
}
fn receive_at(recipient: &str, ids: &[i64], c: i64, at: i64, generation: i64) -> Json {
    json!({
        "type": "message.received", "at": iso(at), "recipient": recipient, "generation": generation,
        "claimId": claim_id(c), "messageIds": ids.iter().map(|n| msg(*n)).collect::<Vec<_>>(),
    })
}
fn receive(recipient: &str, ids: &[i64], c: i64) -> Json {
    receive_at(recipient, ids, c, 3_000, 1)
}
fn ack(recipient: &str, ids: &[i64], at: i64, generation: i64) -> Json {
    json!({
        "type": "message.acknowledged", "at": iso(at), "recipient": recipient, "generation": generation,
        "messageIds": ids.iter().map(|n| msg(*n)).collect::<Vec<_>>(),
    })
}
fn lapse(recipient: &str, c: i64, not_before: i64, reached: bool) -> Json {
    json!({
        "type": "message.claim-lapsed", "at": iso(3_000), "recipient": recipient, "claimId": claim_id(c),
        "notBefore": iso(not_before), "mayHaveReached": reached,
    })
}
fn close(id: &str, at: i64, reason: &str) -> Json {
    json!({ "type": "participant.closed", "at": iso(at), "participantId": id, "reason": reason })
}
fn cancel(n: i64, at: i64, over: Json) -> Json {
    with(
        json!({ "type": "message.cancelled", "at": iso(at), "messageId": msg(n) }),
        over,
    )
}

fn names() -> (String, String, String) {
    (pid("A"), pid("B"), pid("C"))
}
fn team(limits: PeerLimits) -> Journal {
    let mut journal = Journal::new(limits);
    let (a, b, c) = names();
    journal
        .add(opened())
        .add(register(&a, json!({})))
        .add(register(&b, json!({})))
        .add(register(&c, json!({})));
    journal
}
fn defaults() -> PeerLimits {
    PeerLimits::DEFAULTS
}

#[test]
fn starts_with_scope_opened_once_and_takes_every_seq_in_order() {
    let (a, ..) = names();
    let mut j = Journal::new(defaults());
    assert_eq!(j.refused(register(&a, json!({}))), "PEER_INVALID");
    j.add(opened());
    assert_eq!(j.refused(opened()), "PEER_INVALID");
    let error = j
        .attempt(with(register(&a, json!({})), json!({ "seq": 5 })))
        .unwrap_err();
    assert!(error.message().contains("expected seq 1"));
}

#[test]
fn refuses_reserved_kinds_with_peer_unsupported() {
    let (a, ..) = names();
    let mut j = Journal::new(defaults());
    let workspace = json!({ "scope": { "kind": "workspace", "scopeId": scope(), "workspaceId": "w" } });
    assert_eq!(j.refused(with(opened(), workspace)), "PEER_UNSUPPORTED");
    j.add(opened());
    let principal = json!({ "binding": { "kind": "principal", "principalId": "p" } });
    assert_eq!(j.refused(register(&a, principal)), "PEER_UNSUPPORTED");
}

#[test]
fn keeps_pull_delivery_to_principal_participants_and_principals_to_pull() {
    let (a, b, _) = names();
    let mut j = Journal::new(defaults());
    j.add(opened());
    let principal = json!({ "kind": "principal", "principalId": "p", "threadId": "thr_1" });
    assert_eq!(
        j.refused(register(&a, json!({ "deliveryMode": "pull" }))),
        "PEER_INVALID"
    );
    assert_eq!(j.refused(register(&a, json!({ "binding": principal }))), "PEER_INVALID");
    j.add(register(&a, json!({ "binding": principal, "deliveryMode": "pull" })));
    assert_eq!(j.state.participants[&a].delivery_mode, PeerDeliveryMode::Pull);
    // It reads only through the daemon's tools, never at a checkpoint.
    j.add(register(&b, json!({})));
    let checkpoint = with(claim(&a, &[1], 1), json!({ "via": "checkpoint" }));
    assert_eq!(j.refused(checkpoint), "PEER_UNSUPPORTED");
}

#[test]
fn never_changes_the_state_it_is_given() {
    let (a, b, _) = names();
    let mut j = team(defaults());
    let kept = j.state.clone();
    let before = crate::peers_vectors::state_json(&kept);
    j.send(1, &a, &[&b], 1_000, json!({}));
    j.add(claim(&b, &[1], 1)).add(receive(&b, &[1], 1));
    assert_eq!(crate::peers_vectors::state_json(&kept), before);
    assert!(!kept.messages.contains_key(&msg(1)));
}

#[test]
fn registers_once_at_generation_1_open_in_the_journals_scope() {
    let (a, ..) = names();
    let x = pid("X");
    let j = team(defaults());
    assert_eq!(j.state.participants[&a].generation, 1);
    for (id, over) in [
        (&a, json!({})),
        (&x, json!({ "generation": 2 })),
        (&x, json!({ "state": "closed", "closeReason": "cancelled" })),
        (&x, json!({ "scopeId": peer_run_scope_id("other") })),
    ] {
        assert_eq!(j.refused(register(id, over)), "PEER_INVALID");
    }
}

#[test]
fn advances_the_generation_by_exactly_one_and_lapses_the_old_ones_claims() {
    let (a, b, _) = names();
    let mut j = team(defaults());
    j.send(1, &a, &[&b], 1_000, json!({})).add(claim(&b, &[1], 1));
    let advance = |generation: i64| {
        json!({
            "type": "participant.generation", "at": iso(2_500), "participantId": b, "generation": generation,
            "attempt": { "stepRunId": "s_B2" }, "deliveryMode": "checkpoint",
        })
    };
    assert_eq!(j.refused(advance(3)), "PEER_STALE");
    assert_eq!(j.refused(advance(1)), "PEER_STALE");
    j.add(advance(2));
    let now = &j.state.participants[&b];
    assert_eq!((now.generation, now.delivery_mode), (2, PeerDeliveryMode::Checkpoint));
    let delivery = j.delivery(1, &b);
    assert_eq!(
        (delivery.state, delivery.redelivery, delivery.attempts, &delivery.claim),
        (PeerDeliveryState::Pending, Some(true), 1, &None)
    );
    // The old generation can no longer claim, confirm or acknowledge.
    let checkpoint = json!({ "via": "checkpoint" });
    assert_eq!(j.refused(receive(&b, &[1], 1)), "PEER_STALE");
    assert_eq!(
        j.refused(with(claim_at(&b, &[1], 2, 3_000, 1), checkpoint.clone())),
        "PEER_STALE"
    );
    j.add(with(claim_at(&b, &[1], 2, 3_000, 2), checkpoint));
    assert_eq!(j.refused(receive_at(&b, &[1], 2, 3_500, 1)), "PEER_STALE");
    j.add(receive_at(&b, &[1], 2, 3_500, 2));
    assert_eq!(j.refused(ack(&b, &[1], 4_000, 1)), "PEER_STALE");
}

#[test]
fn closes_once_and_a_closed_participant_never_reopens() {
    let (a, b, _) = names();
    let mut j = team(defaults());
    j.send(1, &a, &[&b], 1_000, json!({}))
        .send(2, &a, &[&b], 1_100, json!({}))
        .add(claim(&b, &[1], 1))
        .add(close(&b, 5_000, "step-completed"));
    for n in [1, 2] {
        let delivery = j.delivery(n, &b);
        assert_eq!(delivery.state, PeerDeliveryState::Undeliverable);
        assert_eq!(
            delivery.undeliverable_reason,
            Some(PeerUndeliverableReason::RecipientClosed)
        );
    }
    assert_eq!(j.state.messages[&msg(1)].ended_at.as_deref(), Some(iso(5_000).as_str()));
    let again = json!({ "at": iso(5_001) });
    let advance = json!({
        "type": "participant.generation", "at": iso(5_002), "participantId": b, "generation": 2,
        "attempt": { "stepRunId": "x" }, "deliveryMode": "tools",
    });
    for draft in [
        close(&b, 5_001, "cancelled"),
        // A replayed registration cannot resurrect it.
        with(register(&b, json!({})), again),
        advance,
        admit(3, &a, &[&b], 6_000, json!({}), &[2]),
    ] {
        assert_eq!(j.refused(draft), "PEER_CLOSED");
    }
}

#[test]
fn a_revoked_close_says_so_on_each_undeliverable_delivery() {
    let (a, b, _) = names();
    let mut j = team(defaults());
    j.send(1, &a, &[&b], 1_000, json!({})).add(close(&b, 5_000, "revoked"));
    assert_eq!(
        j.delivery(1, &b).undeliverable_reason,
        Some(PeerUndeliverableReason::Revoked)
    );
}

#[test]
fn gives_each_recipient_its_own_gap_free_sequence() {
    let (a, b, c) = names();
    let mut j = team(defaults());
    j.send(1, &a, &[&b, &c], 1_000, json!({}))
        .send(2, &c, &[&b], 1_100, json!({}));
    let first = j.delivery(1, &b);
    assert_eq!(
        (first.seq, first.state, first.attempts),
        (0, PeerDeliveryState::Pending, 0)
    );
    assert_eq!((j.delivery(2, &b).seq, j.delivery(1, &c).seq), (1, 0));
    assert_eq!(j.state.admitted_count, 2);
    assert_eq!(j.refused(admit(3, &a, &[&b], 1_200, json!({}), &[5])), "PEER_INVALID");
    let other = json!({ "deliveries": [{ "recipient": c, "seq": 1 }] });
    assert_eq!(
        j.refused(with(admit(3, &a, &[&b], 1_200, json!({}), &[2]), other)),
        "PEER_INVALID"
    );
}

#[test]
fn refuses_an_unknown_or_stale_sender_one_without_send_and_a_recipient_outside_the_group() {
    let (a, b, _) = names();
    let (outsider, read_only, deaf, nobody) = (pid("OUT"), pid("RO"), pid("DEAF"), pid("NOBODY"));
    let mut j = team(defaults());
    j.add(register(&outsider, json!({ "groups": ["other"] })))
        .add(register(&read_only, json!({ "can": ["receive"] })))
        .add(register(&deaf, json!({ "can": ["discover", "send"] })));
    let stale = json!({ "sender": { "participantId": a, "generation": 2 } });
    let other = json!({ "provenance": {
        "workflowId": "wf", "workflowVersion": "1", "configurationGeneration": "g1", "group": "other",
    } });
    for (from, to, over, code) in [
        (&nobody, &b, json!({}), "PEER_NOT_FOUND"),
        (&a, &b, stale, "PEER_STALE"),
        (&read_only, &b, json!({}), "PEER_FORBIDDEN"),
        (&a, &outsider, json!({}), "PEER_NOT_FOUND"),
        (&a, &nobody, json!({}), "PEER_NOT_FOUND"),
        (&a, &deaf, json!({}), "PEER_FORBIDDEN"),
        (&a, &b, other, "PEER_FORBIDDEN"),
    ] {
        assert_eq!(j.refused(admit(1, from, &[to], 1_000, over, &[])), code);
    }
}

#[test]
fn refuses_a_reply_to_a_message_not_in_the_scope_and_a_second_message_under_one_id() {
    let (a, b, c) = names();
    let mut j = team(defaults());
    assert_eq!(
        j.refused(admit(1, &a, &[&b], 1_000, json!({ "inReplyTo": msg(99) }), &[])),
        "PEER_NOT_FOUND"
    );
    j.send(1, &a, &[&b], 1_000, json!({}));
    assert_eq!(
        j.refused(admit(1, &c, &[&b], 1_100, json!({ "idempotencyKey": "other" }), &[1])),
        "PEER_INVALID"
    );
    j.send(2, &b, &[&a], 1_200, json!({ "inReplyTo": msg(1), "threadId": msg(1) }));
}

#[test]
fn names_each_limit_it_refuses_under_and_a_replay_accepts_what_higher_ones_admitted() {
    let (a, b, c) = names();
    let tight = limits(json!({
        "maxFanOut": 1, "maxBodyBytes": 4, "maxArtifactRefs": 1, "ttlMs": 1_000, "maxMessagesPerScope": 2,
        "sendsPerMinute": 1, "mailboxDepth": 1, "idempotencyRetentionMs": DAY,
    }));
    let mut j = team(defaults());
    let limited = |j: &Journal, draft: Json| {
        let error = apply_peer_event(&j.state, &j.event(draft), Some(&tight)).unwrap_err();
        error.detail("limit").unwrap().as_str().unwrap().to_owned()
    };
    let short = json!({ "body": "hi", "expiresAt": iso(1_500) });
    let one = |to: &[&str], over: Json| admit(1, &a, to, 1_000, over, &[]);
    assert_eq!(limited(&j, one(&[&b, &c], short.clone())), "maxFanOut");
    assert_eq!(
        limited(&j, one(&[&b], with(short.clone(), json!({ "body": "too long" })))),
        "maxBodyBytes"
    );
    let refs = json!({ "artifactRefs": [{ "artifactId": "a" }, { "artifactId": "b" }] });
    assert_eq!(limited(&j, one(&[&b], with(short.clone(), refs))), "maxArtifactRefs");
    assert_eq!(limited(&j, one(&[&b], json!({ "body": "hi" }))), "ttlMs");
    j.state = apply_peer_event(&j.state, &j.event(one(&[&b], short)), Some(&tight)).unwrap();
    let hi = |until: i64| json!({ "body": "hi", "expiresAt": iso(until) });
    assert_eq!(
        limited(&j, admit(2, &a, &[&c], 2_000, hi(2_500), &[])),
        "sendsPerMinute"
    );
    assert_eq!(limited(&j, admit(2, &c, &[&b], 2_000, hi(2_500), &[1])), "mailboxDepth");
    // A minute later the sender may send again; the scope's lifetime cap still counts.
    let second = j.event(admit(2, &a, &[&c], 70_000, hi(70_500), &[]));
    j.state = apply_peer_event(&j.state, &second, Some(&tight)).unwrap();
    assert_eq!(
        limited(&j, admit(3, &c, &[&a], 71_000, hi(71_500), &[])),
        "maxMessagesPerScope"
    );
    // Without limits (a replay) the same events apply.
    let third = j.event(admit(3, &c, &[&a, &b], 71_000, json!({}), &[0, 1]));
    apply_peer_event(&j.state, &third, None).unwrap();
}

#[test]
fn holds_an_idempotency_key_while_its_message_is_live_and_for_the_retention_after() {
    let (a, b, _) = names();
    let key = || json!({ "idempotencyKey": "k" });
    let mut j = team(limits(json!({ "idempotencyRetentionMs": 10_000 })));
    j.send(1, &a, &[&b], 1_000, key());
    assert_eq!(
        j.refused(admit(2, &a, &[&b], 1_100, key(), &[1])),
        "PEER_IDEMPOTENCY_CONFLICT"
    );
    assert_eq!(j.state.idempotency[&a]["k"].message_id, msg(1));
    j.add(claim(&b, &[1], 1)).add(receive(&b, &[1], 1));
    assert_eq!(j.state.messages[&msg(1)].ended_at, Some(iso(3_000)));
    // Still within retention.
    assert_eq!(
        j.refused(admit(2, &a, &[&b], 12_000, key(), &[1])),
        "PEER_IDEMPOTENCY_CONFLICT"
    );
    // After it, the key is forgotten and may name a new message.
    j.send(2, &a, &[&b], 13_001, key());
    assert_eq!(j.state.idempotency[&a]["k"].message_id, msg(2));
}

#[test]
fn claims_for_the_current_generation_and_fences_receipt_by_claim_and_deadline() {
    let (a, b, _) = names();
    let mut j = team(defaults());
    j.send(1, &a, &[&b], 1_000, json!({}))
        .send(2, &a, &[&b], 1_100, json!({}));
    assert_eq!(j.refused(claim_at(&b, &[1], 1, 2_000, 2)), "PEER_STALE");
    assert_eq!(j.refused(claim(&b, &[1, 1], 1)), "PEER_INVALID");
    assert_eq!(j.refused(claim(&b, &[99], 1)), "PEER_NOT_FOUND");
    let late = json!({ "deadline": iso(1_000) });
    assert_eq!(j.refused(with(claim(&b, &[1], 1), late)), "PEER_INVALID");
    j.add(claim(&b, &[1], 1));
    let held = j.delivery(1, &b);
    assert_eq!((held.state, held.attempts), (PeerDeliveryState::Claimed, 1));
    assert_eq!(held.claim.as_ref().unwrap().claim_id, claim_id(1));
    assert_eq!(j.refused(claim(&b, &[1], 2)), "PEER_STATE");
    assert_eq!(j.refused(claim(&b, &[2], 1)), "PEER_INVALID"); // claim id in use
    assert_eq!(j.refused(receive(&b, &[1], 9)), "PEER_STALE");
    assert_eq!(j.refused(receive(&b, &[2], 1)), "PEER_STALE");
    // Past the deadline.
    assert_eq!(j.refused(receive_at(&b, &[1], 1, 2_000 + 120_000, 1)), "PEER_STALE");
    assert_eq!(j.refused(ack(&b, &[1], 4_000, 1)), "PEER_STATE");
    j.add(receive(&b, &[1], 1));
    let received = j.delivery(1, &b);
    assert_eq!(
        (received.state, received.received_via),
        (PeerDeliveryState::Received, Some(PeerDeliveredVia::Tools))
    );
    assert_eq!(j.refused(receive(&b, &[1], 1)), "PEER_STALE");
    j.add(ack(&b, &[1], 4_000, 1));
    assert_eq!(j.delivery(1, &b).state, PeerDeliveryState::Acknowledged);
    assert_eq!(j.refused(ack(&b, &[1], 4_000, 1)), "PEER_STATE");
}

#[test]
fn claims_by_tools_only_for_a_tools_participant() {
    let (a, ..) = names();
    let checkpoint = pid("CP");
    let mut j = team(defaults());
    j.add(register(
        &checkpoint,
        json!({ "deliveryMode": "checkpoint", "can": ["receive"] }),
    ));
    j.send(1, &a, &[&checkpoint], 1_000, json!({}));
    assert_eq!(j.refused(claim(&checkpoint, &[1], 1)), "PEER_UNSUPPORTED");
    j.add(with(claim(&checkpoint, &[1], 1), json!({ "via": "checkpoint" })));
}

#[test]
fn lapses_a_claim_back_to_pending_with_its_backoff_and_refuses_a_claim_before_it() {
    let (a, b, _) = names();
    let mut j = team(defaults());
    j.send(1, &a, &[&b], 1_000, json!({})).add(claim(&b, &[1], 1));
    assert_eq!(j.refused(lapse(&b, 9, 4_000, false)), "PEER_STALE");
    j.add(lapse(&b, 1, 9_000, false));
    let delivery = j.delivery(1, &b);
    assert_eq!(
        (delivery.state, &delivery.not_before, delivery.redelivery),
        (PeerDeliveryState::Pending, &Some(iso(9_000)), None)
    );
    assert_eq!(j.refused(claim_at(&b, &[1], 2, 5_000, 1)), "PEER_STATE");
    assert!(claimable_peer_deliveries(&j.state, &b, T0 + 5_000, PeerQueryOptions::default()).is_empty());
    j.add(claim_at(&b, &[1], 2, 9_000, 1));
    assert_eq!(j.delivery(1, &b).attempts, 2);
}

#[test]
fn fails_a_delivery_only_when_its_attempts_are_spent_and_refuses_a_claim_past_them() {
    let (a, b, _) = names();
    let mut j = team(limits(json!({ "maxDeliveryAttempts": 1 })));
    j.send(1, &a, &[&b], 1_000, json!({}));
    let failed = |at: i64| json!({ "type": "message.failed", "at": iso(at), "messageId": msg(1), "recipient": b });
    assert_eq!(j.refused(failed(1_500)), "PEER_STATE");
    j.add(claim(&b, &[1], 1)).add(lapse(&b, 1, 3_000, true));
    assert_eq!(j.refused(claim_at(&b, &[1], 2, 4_000, 1)), "PEER_LIMIT");
    j.add(failed(4_000));
    assert_eq!(j.delivery(1, &b).state, PeerDeliveryState::Failed);
}

#[test]
fn cancel_and_receipt_exactly_one_wins() {
    let (a, b, _) = names();
    let by_sender = || cancel(1, 5_000, json!({ "by": "sender" }));
    let mut received = team(defaults());
    received
        .send(1, &a, &[&b], 1_000, json!({}))
        .add(claim(&b, &[1], 1))
        .add(receive(&b, &[1], 1));
    assert_eq!(received.refused(by_sender()), "PEER_STATE");

    let mut cancelled = team(defaults());
    cancelled
        .send(1, &a, &[&b], 1_000, json!({}))
        .add(claim(&b, &[1], 1))
        .add(by_sender());
    let delivery = cancelled.delivery(1, &b);
    assert_eq!(
        (delivery.state, delivery.cancelled_by, &delivery.claim),
        (PeerDeliveryState::Cancelled, Some(PeerCancelledBy::Sender), &None)
    );
    assert_eq!(cancelled.refused(receive_at(&b, &[1], 1, 6_000, 1)), "PEER_STALE");
}

#[test]
fn cancels_named_recipients_only_and_an_operators_cancel_names_the_operator() {
    let (a, b, c) = names();
    let mut j = team(defaults());
    j.send(1, &a, &[&b, &c], 1_000, json!({}));
    assert_eq!(j.refused(cancel(1, 2_000, json!({ "by": "operator" }))), "PEER_INVALID");
    j.add(cancel(
        1,
        2_000,
        json!({ "by": "operator", "principalId": "op", "recipients": [c] }),
    ));
    assert_eq!(j.delivery(1, &c).state, PeerDeliveryState::Cancelled);
    assert_eq!(j.delivery(1, &b).state, PeerDeliveryState::Pending);
    assert_eq!(
        j.refused(cancel(1, 2_100, json!({ "by": "sender", "recipients": [c] }))),
        "PEER_STATE"
    );
    assert_eq!(
        j.refused(cancel(99, 2_100, json!({ "by": "sender" }))),
        "PEER_NOT_FOUND"
    );
}

#[test]
fn expires_only_after_the_messages_time_and_a_claim_after_it_is_refused() {
    let (a, b, _) = names();
    let mut j = team(defaults());
    j.send(1, &a, &[&b], 1_000, json!({ "expiresAt": iso(10_000) }));
    let expire = |at: i64| json!({ "type": "message.expired", "at": iso(at), "messageId": msg(1), "recipients": [b] });
    assert_eq!(j.refused(expire(9_999)), "PEER_STATE");
    assert_eq!(j.refused(claim_at(&b, &[1], 1, 10_000, 1)), "PEER_STATE");
    let sweep = due_peer_sweep(&j.state, T0 + 10_000, PeerQueryOptions::default());
    assert_eq!(sweep.expired[&msg(1)], std::slice::from_ref(&b));
    assert_eq!(next_peer_sweep_at(&j.state, T0 + 1_000), Some(T0 + 10_000));
    j.add(expire(10_000));
    assert_eq!(j.delivery(1, &b).state, PeerDeliveryState::Expired);
    assert_eq!(j.refused(expire(10_001)), "PEER_STATE");
    assert_eq!(next_peer_sweep_at(&j.state, T0 + 10_000), None);
}

#[test]
fn marks_one_recipient_undeliverable() {
    let (a, b, _) = names();
    let mut j = team(defaults());
    j.send(1, &a, &[&b], 1_000, json!({}));
    let undeliverable = |at: i64, reason: &str| {
        json!({
            "type": "message.undeliverable", "at": iso(at), "messageId": msg(1), "recipient": b, "reason": reason,
        })
    };
    j.add(undeliverable(2_000, "bridge-refused"));
    let delivery = j.delivery(1, &b);
    assert_eq!(delivery.state, PeerDeliveryState::Undeliverable);
    assert_eq!(
        delivery.undeliverable_reason,
        Some(PeerUndeliverableReason::BridgeRefused)
    );
    assert_eq!(j.refused(undeliverable(2_100, "revoked")), "PEER_STATE");
}

#[test]
fn hands_high_priority_out_first_then_each_recipients_own_order() {
    let (a, b, c) = names();
    let mut j = team(defaults());
    j.send(1, &a, &[&b], 1_000, json!({}))
        .send(2, &c, &[&b], 1_100, json!({ "priority": "high" }))
        .send(3, &a, &[&b], 1_200, json!({}));
    let queue = claimable_peer_deliveries(&j.state, &b, T0 + 2_000, PeerQueryOptions::default());
    let ids: Vec<_> = queue.iter().map(|q| q.message.envelope.message_id.clone()).collect();
    assert_eq!(ids, [msg(2), msg(1), msg(3)]);
}

#[test]
fn replays_a_non_default_retention_exactly_as_the_writer_held_it() {
    let (a, b, _) = names();
    let mut j = team(limits(json!({ "idempotencyRetentionMs": 7 * DAY })));
    j.send(1, &a, &[&b], 1_000, json!({ "idempotencyKey": "k" }))
        .add(claim(&b, &[1], 1))
        .add(receive(&b, &[1], 1))
        // Day 2: the same sender sends under another key. The writer still holds "k" (7 days).
        .send(2, &a, &[&b], 2 * DAY, json!({ "idempotencyKey": "other" }));
    let held = |state: &PeerScopeState, at: i64| {
        held_peer_idempotency_key(state, &a, "k", T0 + at).map(|held| held.message_id.clone())
    };
    assert_eq!(held(&j.state, 2 * DAY), Some(msg(1)));
    let empty = PeerScopeState::default();
    let whole = replay_peer_events(&j.events, &empty).unwrap();
    assert_eq!(whole, j.state);
    let one_by_one = |state: PeerScopeState, event| apply_peer_event(&state, event, None);
    assert_eq!(j.events.iter().try_fold(empty.clone(), one_by_one).unwrap(), j.state);
    for cut in 1..j.events.len() {
        let (first, rest) = j.events.split_at(cut);
        let half = replay_peer_events(first, &empty).unwrap();
        assert_eq!(replay_peer_events(rest, &half).unwrap(), j.state);
    }
    // Reopened under today's configuration (the default 24 hours): the key still conflicts.
    let mut reopened = Journal::new(defaults());
    reopened.state = whole;
    let key = || json!({ "idempotencyKey": "k" });
    assert_eq!(
        reopened.refused(admit(3, &a, &[&b], 2 * DAY + 1_000, key(), &[2])),
        "PEER_IDEMPOTENCY_CONFLICT"
    );
    // After the recorded week it is free again.
    reopened.send(3, &a, &[&b], 3_000 + 7 * DAY, key());
    assert_eq!(held(&reopened.state, 7 * DAY + 3_000), Some(msg(3)));
}

#[test]
fn refuses_a_writers_admission_that_does_not_record_the_retention_in_force() {
    let (a, b, _) = names();
    let week = limits(json!({ "idempotencyRetentionMs": 7 * DAY }));
    let j = team(week);
    let mut event = with(
        admit(1, &a, &[&b], 1_000, json!({}), &[]),
        json!({ "seq": j.state.next_seq }),
    );
    let apply = |event: &Json| {
        apply_peer_event(
            &j.state,
            &serde_json::from_value(event.clone()).unwrap(),
            Some(&j.limits),
        )
    };
    assert!(apply(&event).unwrap_err().message().contains("retention in force"));
    event["idempotencyRetentionMs"] = json!(7 * DAY);
    apply(&event).unwrap();
}

#[test]
fn treats_an_odd_key_as_data_on_write_and_on_replay() {
    let (a, b, _) = names();
    for key in [
        "__proto__",
        "constructor",
        "toString",
        "hasOwnProperty",
        "messageId",
        "contentHash",
    ] {
        let mut j = team(defaults());
        j.send(1, &a, &[&b], 1_000, json!({ "idempotencyKey": key }));
        let conflict = |j: &Journal, content: &str, n: i64, seq: i64, at: i64| {
            let over = json!({ "idempotencyKey": key, "contentHash": content });
            let error = j.attempt(admit(n, &a, &[&b], at, over, &[seq])).unwrap_err();
            assert!(error.is(ErrorCode::PeerIdempotencyConflict));
            error.detail("sameContent").unwrap().as_bool().unwrap()
        };
        let other = "f".repeat(64);
        assert!(conflict(&j, &hash(1), 2, 1, 1_100));
        assert!(!conflict(&j, &other, 2, 1, 1_100));
        // A normal key is unaffected by the odd one.
        j.send(2, &a, &[&b], 1_200, json!({ "idempotencyKey": "normal" }));
        let mut replayed = Journal::new(defaults());
        replayed.state = replay_peer_events(&j.events, &PeerScopeState::default()).unwrap();
        assert_eq!(replayed.state, j.state);
        assert!(!conflict(&replayed, &other, 3, 2, 1_300));
        let held = held_peer_idempotency_key(&replayed.state, &a, key, T0 + 1_300).unwrap();
        assert_eq!(held.message_id, msg(1));
        assert!(held_peer_idempotency_key(&j.state, &a, "valueOf", T0).is_none());
    }
}

#[test]
fn answers_a_same_content_retry_before_any_limit_the_original_fills() {
    let (a, b, _) = names();
    let mut j = team(limits(
        json!({ "mailboxDepth": 1, "sendsPerMinute": 1, "maxMessagesPerScope": 1 }),
    ));
    j.send(1, &a, &[&b], 1_000, json!({ "idempotencyKey": "k" }));
    let over = json!({ "idempotencyKey": "k", "contentHash": hash(1) });
    let error = j.attempt(admit(2, &a, &[&b], 1_100, over, &[1])).unwrap_err();
    assert!(error.is(ErrorCode::PeerIdempotencyConflict));
    assert_eq!(error.detail("messageId"), Some(&json!(msg(1))));
    assert_eq!(error.detail("sameContent"), Some(&json!(true)));
}

#[test]
fn refuses_event_time_that_goes_backwards() {
    let (a, b, _) = names();
    let mut j = team(defaults());
    j.send(1, &a, &[&b], 5_000, json!({}));
    assert_eq!(j.refused(admit(2, &a, &[&b], 4_999, json!({}), &[1])), "PEER_INVALID");
    j.send(2, &a, &[&b], 5_000, json!({}));
}

#[test]
fn admits_under_limits_only_a_message_created_by_its_admission_and_not_yet_expired() {
    let (a, b, _) = names();
    let mut j = team(defaults());
    let times = |created: i64, expires: i64| json!({ "createdAt": iso(created), "expiresAt": iso(expires) });
    for over in [times(1_001, 60_000), times(0, 1_000)] {
        assert_eq!(j.refused(admit(1, &a, &[&b], 1_000, over, &[])), "PEER_INVALID");
    }
    j.send(1, &a, &[&b], 1_000, times(500, 30_000));
    assert_eq!(j.state.messages[&msg(1)].admitted_at, Some(iso(1_000)));
}

#[test]
fn bounds_a_claims_lease_and_a_lapses_backoff_by_its_own_time() {
    let (a, b, _) = names();
    let mut j = team(limits(json!({ "claimTtlMs": 60_000 })));
    j.send(1, &a, &[&b], 1_000, json!({}));
    let until = |at: i64| with(claim(&b, &[1], 1), json!({ "deadline": iso(at) }));
    assert_eq!(j.refused(until(2_000 + 60_001)), "PEER_LIMIT");
    j.add(until(2_000 + 60_000));
    assert_eq!(j.refused(lapse(&b, 1, 2_999, false)), "PEER_INVALID");
}

#[test]
fn refuses_a_send_from_a_checkpoint_participant_which_has_no_tools() {
    let (_, b, _) = names();
    let checkpoint = pid("CP");
    let mut j = team(defaults());
    j.add(register(&checkpoint, json!({ "deliveryMode": "checkpoint" })));
    assert_eq!(
        j.refused(admit(1, &checkpoint, &[&b], 1_000, json!({}), &[])),
        "PEER_FORBIDDEN"
    );
}

#[test]
fn keeps_a_delivery_with_spent_attempts_out_of_the_queue_and_owes_it_a_failure() {
    let (a, b, _) = names();
    let mut j = team(limits(json!({ "maxDeliveryAttempts": 1 })));
    j.send(1, &a, &[&b], 1_000, json!({}))
        .send(2, &a, &[&b], 1_100, json!({}))
        .add(claim(&b, &[1], 1))
        .add(lapse(&b, 1, 3_000, false));
    let options = PeerQueryOptions {
        max_delivery_attempts: Some(1),
    };
    let queue = claimable_peer_deliveries(&j.state, &b, T0 + 4_000, options);
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].message.envelope.message_id, msg(2));
    let owed = PeerSweptDelivery {
        message_id: msg(1),
        recipient: b,
    };
    assert_eq!(due_peer_sweep(&j.state, T0 + 4_000, options).failed, [owed]);
    assert!(
        due_peer_sweep(&j.state, T0 + 4_000, PeerQueryOptions::default())
            .failed
            .is_empty()
    );
}

#[test]
fn replay_grows_in_proportion_to_the_journal_not_its_square() {
    let (a, b, c) = names();
    let journal = |n: i64| {
        let mut drafts = vec![
            opened(),
            register(&a, json!({})),
            register(&b, json!({})),
            register(&c, json!({})),
        ];
        for i in 0..n {
            let at = 1_000 + i * 10;
            drafts.push(admit(i, &a, &[&b], at, json!({}), &[i]));
            drafts.push(claim_at(&b, &[i], i, at + 1, 1));
            drafts.push(receive_at(&b, &[i], i, at + 2, 1));
        }
        drafts
            .into_iter()
            .enumerate()
            .map(|(seq, draft)| serde_json::from_value(with(draft, json!({ "seq": seq }))).unwrap())
            .collect::<Vec<PeerEvent>>()
    };
    let best = |events: &[PeerEvent]| {
        (0..3)
            .map(|_| {
                let start = std::time::Instant::now();
                replay_peer_events(events, &PeerScopeState::default()).unwrap();
                start.elapsed().as_secs_f64()
            })
            .fold(f64::INFINITY, f64::min)
    };
    let (small, large) = (journal(1_000), journal(4_000));
    // Four times the events: a linear replay takes about four times as long, a quadratic one sixteen.
    assert!(best(&large) / best(&small).max(0.001) < 9.0);
}
