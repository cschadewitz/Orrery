//! The mailbox journal's reducer (ADR 0013, #375): `apply_peer_event` checks one event against the
//! state it follows and returns the state after it, or a typed peer refusal.
//!
//! Two kinds of rule, kept apart on purpose so that a stored journal always replays:
//!
//! - **Structural rules** hold for every event, on every write and every replay: the gap-free
//!   `seq`, the scope opened first, a participant registered once and never reopened, generations
//!   that advance by one, claims fenced by generation and claim id, deliveries that move only along
//!   the edges of their state machine, cancel that cannot follow receipt, expiry that cannot come
//!   before its time. Nothing configurable is part of them.
//! - **Admission rules** (`limits`) are the configured limits and the idempotency-key check. The
//!   writer applies them to the event it proposes, against the limits in force at that moment. A
//!   replay does not, because the configuration may have changed since: an event admitted under a
//!   higher limit stays admitted.
//!
//! Idempotency keys are kept while their message is live (any delivery `pending` or `claimed`) and
//! for the retention its `message.admitted` event recorded after it ends. The retention is journal
//! data, never today's configuration, so a replay holds exactly the keys the writer held.
//!
//! Event time (`at`) never goes backwards, and every deadline, expiry and retention decision is made
//! in it, so the fold stays deterministic.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use indexmap::{IndexMap, IndexSet};
use orrery_base::{ErrorCode, Json, OrreryError, Result, iso_from_ms, json};

use super::delivery::{is_live_peer_delivery, is_terminal_peer_delivery};
use super::envelope::peer_body_bytes;
use super::participant::is_principal;
use super::queries::held_key;
use super::reducer::{
    PeerIdempotencyRecord, PeerMessageRecord, PeerScopeState, assert_peer_event_supported, peer_event_at,
    peer_event_seq, peer_event_type,
};
use super::scope::scope_id;
use super::time::ms;
use super::{
    PEER_LIMIT_DEFAULTS, PeerAction, PeerCancelledBy, PeerClaim, PeerCloseReason, PeerDeliveredVia, PeerDelivery,
    PeerDeliveryMode, PeerDeliveryState, PeerEvent, PeerEventMessageAcknowledged, PeerEventMessageAdmitted,
    PeerEventMessageCancelled, PeerEventMessageClaimLapsed, PeerEventMessageClaimed, PeerEventMessageExpired,
    PeerEventMessageFailed, PeerEventMessageReceived, PeerEventMessageUndeliverable, PeerEventParticipantClosed,
    PeerEventParticipantGeneration, PeerEventParticipantRegistered, PeerLimits, PeerParticipant, PeerParticipantState,
    PeerScope, PeerUndeliverableReason,
};

/// The edges a delivery may take. `pending → claimed` is a claim, `claimed → pending` a lapse (or a
/// generation advance), `claimed → received` a confirmation, `received → acknowledged` an ack; the
/// rest end a live delivery.
pub fn peer_delivery_transitions(state: PeerDeliveryState) -> &'static [PeerDeliveryState] {
    use PeerDeliveryState::*;
    match state {
        Pending => &[Claimed, Expired, Cancelled, Undeliverable, Failed],
        Claimed => &[Pending, Received, Expired, Cancelled, Undeliverable, Failed],
        Received => &[Acknowledged],
        Acknowledged | Expired | Cancelled | Undeliverable | Failed => &[],
    }
}

fn refusal(code: ErrorCode, event: &PeerEvent, what: &str, details: Json) -> OrreryError {
    let (seq, kind) = (peer_event_seq(event), peer_event_type(event));
    let mut fields = json!({ "seq": seq, "type": kind });
    if let (Json::Object(fields), Json::Object(details)) = (&mut fields, details) {
        fields.extend(details);
    }
    OrreryError::new(code, format!("peer journal #{seq} ({kind}): {what}")).with_details(fields)
}

/// A working copy of a state: nothing reachable from the base state is ever written, because each
/// map and each message is copied when it first changes while another state still holds it.
///
/// It also indexes, the first time a rule asks, each recipient's messages with a live delivery and
/// the claim ids live deliveries hold, and keeps both current as deliveries move.
struct Draft {
    state: PeerScopeState,
    index: Option<Index>,
}

#[derive(Default)]
struct Index {
    /// Recipient → ids of messages with a live delivery to it.
    live: HashMap<String, IndexSet<String>>,
    /// Open claim id → how many live deliveries hold it.
    claims: HashMap<String, i64>,
}

impl Index {
    fn track(&mut self, message_id: &str, delivery: &PeerDelivery, add: bool) {
        if is_live_peer_delivery(delivery.state) {
            let live = self.live.entry(delivery.recipient.clone()).or_default();
            if add {
                live.insert(message_id.to_owned());
            } else {
                live.shift_remove(message_id);
            }
        }
        if let Some(claim) = &delivery.claim {
            *self.claims.entry(claim.claim_id.clone()).or_default() += if add { 1 } else { -1 };
        }
    }
}

impl Draft {
    fn new(base: &PeerScopeState) -> Self {
        Draft {
            state: base.clone(),
            index: None,
        }
    }

    fn participant(&self, id: &str) -> Option<&Arc<PeerParticipant>> {
        self.state.participants.get(id)
    }

    fn set_participant(&mut self, participant: PeerParticipant) {
        Arc::make_mut(&mut self.state.participants).insert(participant.participant_id.clone(), Arc::new(participant));
    }

    fn message(&self, id: &str) -> Option<&Arc<PeerMessageRecord>> {
        self.state.messages.get(id)
    }

    fn add_message(&mut self, record: PeerMessageRecord) {
        let id = record.envelope.message_id.clone();
        if let Some(index) = &mut self.index {
            for delivery in record.deliveries.values() {
                index.track(&id, delivery, true);
            }
        }
        Arc::make_mut(&mut self.state.messages).insert(id, Arc::new(record));
    }

    fn index(&mut self) -> &mut Index {
        let messages = &self.state.messages;
        self.index.get_or_insert_with(|| {
            let mut index = Index::default();
            for message in messages.values() {
                for delivery in message.deliveries.values() {
                    index.track(&message.envelope.message_id, delivery, true);
                }
            }
            index
        })
    }

    /// The live deliveries to `recipient` as they are now, each with its message's id.
    fn live_deliveries(&mut self, recipient: &str) -> Vec<(String, PeerDelivery)> {
        let ids: Vec<String> = self
            .index()
            .live
            .get(recipient)
            .into_iter()
            .flatten()
            .cloned()
            .collect();
        ids.into_iter()
            .filter_map(|id| {
                let delivery = self.message(&id)?.deliveries.get(recipient)?.clone();
                Some((id, delivery))
            })
            .collect()
    }

    /// How many live deliveries `recipient` has.
    fn depth(&mut self, recipient: &str) -> usize {
        self.index().live.get(recipient).map_or(0, IndexSet::len)
    }

    /// Whether a live delivery holds `claim_id`.
    fn claim_in_use(&mut self, claim_id: &str) -> bool {
        self.index().claims.get(claim_id).is_some_and(|held| *held > 0)
    }

    /// Replace one delivery of a message. When the message's last live delivery ends, stamp
    /// `ended_at` and start its idempotency key's retention.
    fn set_delivery(&mut self, message_id: &str, delivery: PeerDelivery, at: &str) {
        let Some(record) = Arc::make_mut(&mut self.state.messages).get_mut(message_id) else {
            return;
        };
        let record = Arc::make_mut(record);
        let any_live = |record: &PeerMessageRecord| record.deliveries.values().any(|d| is_live_peer_delivery(d.state));
        let was_live = any_live(record);
        if let Some(index) = &mut self.index {
            if let Some(before) = record.deliveries.get(&delivery.recipient) {
                index.track(message_id, before, false);
            }
            index.track(message_id, &delivery, true);
        }
        record.deliveries.insert(delivery.recipient.clone(), delivery);
        if was_live && !any_live(record) {
            record.ended_at = Some(at.to_owned());
            let envelope = record.envelope.clone();
            let sender = &envelope.sender.participant_id;
            let key = self.keys(sender).and_then(|keys| keys.get(&envelope.idempotency_key));
            if let Some(key) = key.filter(|key| key.message_id == message_id).cloned() {
                let forget_after = iso_from_ms(ms(at) as i64 + key.retention_ms);
                self.set_key(
                    sender,
                    &envelope.idempotency_key,
                    PeerIdempotencyRecord {
                        forget_after: Some(forget_after),
                        ..key
                    },
                );
            }
        }
    }

    fn recipient_seq(&self, id: &str) -> i64 {
        self.state.next_recipient_seq.get(id).copied().unwrap_or(0)
    }

    fn keys(&self, sender: &str) -> Option<&IndexMap<String, PeerIdempotencyRecord>> {
        self.state.idempotency.get(sender).map(|keys| &**keys)
    }

    fn set_key(&mut self, sender: &str, key: &str, record: PeerIdempotencyRecord) {
        let keys = Arc::make_mut(&mut self.state.idempotency)
            .entry(sender.to_owned())
            .or_default();
        Arc::make_mut(keys).insert(key.to_owned(), record);
    }
}

/// Check `event` against `state` and return the state after it, or a peer refusal when it does not
/// apply. `limits`: apply the admission rules with these; set by the writer for the event it
/// proposes and left out on a replay. A `message.admitted` the writer proposes must record
/// `limits.idempotency_retention_ms` (absent only when that is the default).
pub fn apply_peer_event(
    state: &PeerScopeState,
    event: &PeerEvent,
    limits: Option<&PeerLimits>,
) -> Result<PeerScopeState> {
    let mut draft = Draft::new(state);
    apply_to_draft(&mut draft, event, limits)?;
    Ok(draft.state)
}

/// Fold a whole journal onto `state`, with the structural rules only: what a reader does when it
/// opens a journal. Fails on the first event that does not apply.
pub fn replay_peer_events<'a>(
    events: impl IntoIterator<Item = &'a PeerEvent>,
    state: &PeerScopeState,
) -> Result<PeerScopeState> {
    let mut draft = Draft::new(state);
    for event in events {
        apply_to_draft(&mut draft, event, None)?;
    }
    Ok(draft.state)
}

fn apply_to_draft(draft: &mut Draft, event: &PeerEvent, limits: Option<&PeerLimits>) -> Result<()> {
    let invalid = |what: &str, details: Json| Err(refusal(ErrorCode::PeerInvalid, event, what, details));
    assert_peer_event_supported(event)?;
    let (seq, at) = (peer_event_seq(event), peer_event_at(event));
    let next_seq = draft.state.next_seq;
    if seq != next_seq {
        return invalid(
            &format!("expected seq {next_seq}"),
            json!({ "expectedSeq": next_seq }),
        );
    }
    if ms(at).is_nan() {
        return invalid("at is not a time", json!({}));
    }
    if let Some(last_at) = &draft.state.last_at
        && ms(at) < ms(last_at)
    {
        return invalid("event time went backwards", json!({ "lastAt": last_at }));
    }
    if let PeerEvent::ScopeOpened(opened) = event {
        if draft.state.scope.is_some() {
            return invalid("the scope is already open", json!({}));
        }
        draft.state.scope = Some(opened.scope.clone());
    } else {
        let Some(scope) = draft.state.scope.clone() else {
            return invalid("the journal does not start with scope.opened", json!({}));
        };
        let mut rules = Rules {
            draft,
            scope,
            event,
            at,
            limits,
        };
        match event {
            PeerEvent::ScopeOpened(_) => {}
            PeerEvent::ParticipantRegistered(event) => rules.registered(event)?,
            PeerEvent::ParticipantGeneration(event) => rules.generation(event)?,
            PeerEvent::ParticipantClosed(event) => rules.closed(event)?,
            PeerEvent::MessageAdmitted(event) => rules.admitted(event)?,
            PeerEvent::MessageClaimed(event) => rules.claimed(event)?,
            PeerEvent::MessageClaimLapsed(event) => rules.lapsed(event)?,
            PeerEvent::MessageReceived(event) => rules.received(event)?,
            PeerEvent::MessageAcknowledged(event) => rules.acknowledged(event)?,
            PeerEvent::MessageCancelled(event) => rules.cancelled(event)?,
            PeerEvent::MessageExpired(event) => rules.expired(event)?,
            PeerEvent::MessageUndeliverable(event) => rules.undeliverable(event)?,
            PeerEvent::MessageFailed(event) => rules.failed(event)?,
        }
    }
    draft.state.last_at = Some(at.to_owned());
    draft.state.next_seq += 1;
    Ok(())
}

struct Rules<'a> {
    draft: &'a mut Draft,
    scope: PeerScope,
    event: &'a PeerEvent,
    at: &'a str,
    limits: Option<&'a PeerLimits>,
}

fn has_repeats<T: Eq + std::hash::Hash>(items: &[T]) -> bool {
    items.iter().collect::<HashSet<_>>().len() != items.len()
}

impl Rules<'_> {
    fn refuse<T>(&self, code: ErrorCode, what: &str, details: Json) -> Result<T> {
        Err(refusal(code, self.event, what, details))
    }

    fn invalid<T>(&self, what: &str) -> Result<T> {
        self.refuse(ErrorCode::PeerInvalid, what, json!({}))
    }

    fn limit_reached<T>(&self, limit: &str, details: Json) -> Result<T> {
        let mut fields = json!({ "limit": limit });
        if let (Json::Object(fields), Json::Object(details)) = (&mut fields, details) {
            fields.extend(details);
        }
        self.refuse(ErrorCode::PeerLimit, &format!("the {limit} limit was reached"), fields)
    }

    // ------------------------------------------------------------ participants

    fn registered(&mut self, event: &PeerEventParticipantRegistered) -> Result<()> {
        let participant = &event.participant;
        if participant.scope_id != scope_id(&self.scope) {
            return self.invalid("the participant belongs to another scope");
        }
        if let Some(existing) = self.draft.participant(&participant.participant_id) {
            if existing.state == PeerParticipantState::Closed {
                return self.refuse(
                    ErrorCode::PeerClosed,
                    "a closed participant never reopens",
                    json!({ "participantId": participant.participant_id }),
                );
            }
            return self.invalid("the participant is already registered");
        }
        if participant.generation != 1 {
            return self.invalid("a participant registers at generation 1");
        }
        if participant.state != PeerParticipantState::Registered
            || participant.close_reason.is_some()
            || participant.closed_at.is_some()
        {
            return self.invalid("a participant registers open");
        }
        if has_repeats(&participant.groups) {
            return self.invalid("a group is listed twice");
        }
        // A principal participant (#1890) receives by `pull` and nothing else does; it is never bridged.
        if is_principal(participant) != (participant.delivery_mode == PeerDeliveryMode::Pull) {
            return self.invalid("only a principal participant receives by pull, and it always does");
        }
        if is_principal(participant) && participant.bridged.is_some() {
            return self.invalid("a principal participant is never bridged");
        }
        self.draft.set_participant(participant.clone());
        Ok(())
    }

    fn generation(&mut self, event: &PeerEventParticipantGeneration) -> Result<()> {
        let current = self.open(&event.participant_id)?;
        if is_principal(&current) != (event.delivery_mode == PeerDeliveryMode::Pull) {
            return self.invalid("only a principal participant receives by pull, and it always does");
        }
        if event.generation != current.generation + 1 {
            return self.refuse(
                ErrorCode::PeerStale,
                &format!(
                    "generation {} does not follow {}",
                    event.generation, current.generation
                ),
                json!({ "generation": event.generation, "current": current.generation }),
            );
        }
        self.draft.set_participant(PeerParticipant {
            generation: event.generation,
            attempt: event.attempt.clone(),
            delivery_mode: event.delivery_mode,
            ..(*current).clone()
        });
        // The old generation's claims lapse; what they held may have reached the old session.
        for (message_id, delivery) in self.draft.live_deliveries(&event.participant_id) {
            if delivery.state == PeerDeliveryState::Claimed {
                self.lapse(&message_id, &delivery, true, None)?;
            }
        }
        Ok(())
    }

    fn closed(&mut self, event: &PeerEventParticipantClosed) -> Result<()> {
        let current = self.open(&event.participant_id)?;
        self.draft.set_participant(PeerParticipant {
            state: PeerParticipantState::Closed,
            close_reason: Some(event.reason),
            closed_at: Some(event.at.clone()),
            ..(*current).clone()
        });
        let reason = if event.reason == PeerCloseReason::Revoked {
            PeerUndeliverableReason::Revoked
        } else {
            PeerUndeliverableReason::RecipientClosed
        };
        for (message_id, delivery) in self.draft.live_deliveries(&event.participant_id) {
            self.shift(&message_id, &delivery, PeerDeliveryState::Undeliverable, |next| {
                next.undeliverable_reason = Some(reason);
            })?;
        }
        Ok(())
    }

    // ----------------------------------------------------------------- messages

    fn admitted(&mut self, event: &PeerEventMessageAdmitted) -> Result<()> {
        let (envelope, deliveries) = (&event.envelope, &event.deliveries);
        if envelope.scope_id != scope_id(&self.scope) {
            return self.invalid("the message belongs to another scope");
        }
        if self.draft.message(&envelope.message_id).is_some() {
            return self.invalid("the message id is already used");
        }
        let sender = self.open(&envelope.sender.participant_id)?;
        if envelope.sender.generation != sender.generation {
            return self.refuse(
                ErrorCode::PeerStale,
                "the sender's generation is not its current one",
                json!({ "generation": envelope.sender.generation, "current": sender.generation }),
            );
        }
        if !sender.can.contains(&PeerAction::Send) {
            return self.refuse(ErrorCode::PeerForbidden, "the sender may not send", json!({}));
        }
        if sender.delivery_mode == PeerDeliveryMode::Checkpoint {
            return self.refuse(
                ErrorCode::PeerForbidden,
                "a checkpoint participant has no tools and cannot send",
                json!({}),
            );
        }
        let group = &envelope.provenance.group;
        if !sender.groups.contains(group) {
            return self.refuse(
                ErrorCode::PeerForbidden,
                "the sender is not in the message's group",
                json!({}),
            );
        }
        if !deliveries
            .iter()
            .map(|delivery| &delivery.recipient)
            .eq(&envelope.recipients)
        {
            return self.invalid("the deliveries do not list the recipients in order");
        }
        for delivery in deliveries {
            let recipient = &delivery.recipient;
            let named = || json!({ "participantId": recipient });
            let Some(target) = self.draft.participant(recipient).filter(|t| t.groups.contains(group)) else {
                return self.refuse(ErrorCode::PeerNotFound, "no such peer", named());
            };
            if target.state == PeerParticipantState::Closed {
                return self.refuse(ErrorCode::PeerClosed, "the recipient is closed", named());
            }
            if !receives(target) {
                return self.refuse(
                    ErrorCode::PeerForbidden,
                    "the recipient does not receive messages",
                    named(),
                );
            }
            let next = self.draft.recipient_seq(recipient);
            if delivery.seq != next {
                return self.refuse(
                    ErrorCode::PeerInvalid,
                    &format!("the recipient's next sequence is {next}"),
                    named(),
                );
            }
        }
        for reference in [&envelope.in_reply_to, &envelope.thread_id].into_iter().flatten() {
            if self.draft.message(reference).is_none() {
                return self.refuse(
                    ErrorCode::PeerNotFound,
                    "the message it refers to is not in this scope",
                    json!({ "messageId": reference }),
                );
            }
        }

        let retention_ms = event
            .idempotency_retention_ms
            .unwrap_or(PEER_LIMIT_DEFAULTS.idempotency_retention_ms);
        if let Some(limits) = self.limits {
            // The held key first: a retry of an admitted send is answered as that send, before any
            // limit the original itself now fills (mailbox depth, rate, the scope's cap).
            let keys = self.draft.keys(&sender.participant_id);
            if let Some(held) = keys.and_then(|keys| held_key(keys, &envelope.idempotency_key, ms(&event.at))) {
                let same_content = held.content_hash == envelope.content_hash;
                return self.refuse(
                    ErrorCode::PeerIdempotencyConflict,
                    if same_content {
                        "the idempotency key already admitted this content; answer with that message"
                    } else {
                        "the idempotency key was used for different content"
                    },
                    json!({ "messageId": held.message_id, "sameContent": same_content }),
                );
            }
            if retention_ms != limits.idempotency_retention_ms {
                return self.refuse(
                    ErrorCode::PeerInvalid,
                    "the event must record the idempotency retention in force",
                    json!({ "idempotencyRetentionMs": limits.idempotency_retention_ms }),
                );
            }
            self.admission_limits(event, &sender.participant_id, limits)?;
        }

        let mut records = IndexMap::new();
        let next_seq = Arc::make_mut(&mut self.draft.state.next_recipient_seq);
        for delivery in deliveries {
            records.insert(
                delivery.recipient.clone(),
                PeerDelivery {
                    recipient: delivery.recipient.clone(),
                    seq: delivery.seq,
                    state: PeerDeliveryState::Pending,
                    attempts: 0,
                    claim: None,
                    not_before: None,
                    received_via: None,
                    redelivery: None,
                    undeliverable_reason: None,
                    cancelled_by: None,
                    updated_at: event.at.clone(),
                },
            );
            next_seq.insert(delivery.recipient.clone(), delivery.seq + 1);
        }
        self.draft.add_message(PeerMessageRecord {
            envelope: Arc::new(envelope.clone()),
            deliveries: records,
            admitted_at: Some(event.at.clone()),
            ended_at: None,
        });
        self.draft.set_key(
            &sender.participant_id,
            &envelope.idempotency_key,
            PeerIdempotencyRecord {
                message_id: envelope.message_id.clone(),
                content_hash: envelope.content_hash.clone(),
                retention_ms,
                forget_after: None,
            },
        );
        self.draft.state.admitted_count += 1;
        Ok(())
    }

    fn claimed(&mut self, event: &PeerEventMessageClaimed) -> Result<()> {
        let recipient = self.current(&event.recipient, event.generation)?;
        if !receives(&recipient) {
            return self.refuse(
                ErrorCode::PeerForbidden,
                "the participant does not receive messages",
                json!({}),
            );
        }
        // A principal participant (#1890) pulls its inbox through the daemon's tools, and only so.
        let by_tools = event.via == PeerDeliveredVia::Tools;
        if by_tools
            && !matches!(
                recipient.delivery_mode,
                PeerDeliveryMode::Tools | PeerDeliveryMode::Pull
            )
        {
            return self.refuse(
                ErrorCode::PeerUnsupported,
                "the participant has no tools",
                json!({}),
            );
        }
        if recipient.delivery_mode == PeerDeliveryMode::Pull && !by_tools {
            return self.refuse(
                ErrorCode::PeerUnsupported,
                "a principal participant reads only through the daemon's tools",
                json!({}),
            );
        }
        let (at, deadline) = (ms(&event.at), ms(&event.deadline));
        if deadline.partial_cmp(&at) != Some(std::cmp::Ordering::Greater) {
            return self.invalid("the claim's deadline has passed");
        }
        if let Some(limits) = self.limits
            && deadline - at > limits.claim_ttl_ms as f64
        {
            return self.limit_reached("claimTtlMs", json!({}));
        }
        if has_repeats(&event.message_ids) {
            return self.invalid("a message is claimed twice");
        }
        if self.draft.claim_in_use(&event.claim_id) {
            return self.invalid("the claim id is already in use");
        }
        for message_id in &event.message_ids {
            let (message, delivery) = self.delivery(message_id, &event.recipient)?;
            if delivery.state != PeerDeliveryState::Pending {
                return self.refuse(
                    ErrorCode::PeerState,
                    &format!("the delivery is {}", delivery.state),
                    json!({ "messageId": message_id, "state": delivery.state.as_str() }),
                );
            }
            if let Some(not_before) = &delivery.not_before
                && ms(not_before) > at
            {
                return self.refuse(
                    ErrorCode::PeerState,
                    "the delivery is backing off",
                    json!({ "messageId": message_id, "notBefore": not_before }),
                );
            }
            if ms(&message.envelope.expires_at) <= at {
                return self.refuse(
                    ErrorCode::PeerState,
                    "the message has expired",
                    json!({ "messageId": message_id, "state": "expired" }),
                );
            }
            if let Some(limits) = self.limits
                && delivery.attempts >= limits.max_delivery_attempts
            {
                return self.limit_reached("maxDeliveryAttempts", json!({ "messageId": message_id }));
            }
            self.shift(message_id, &delivery, PeerDeliveryState::Claimed, |next| {
                next.attempts += 1;
                next.claim = Some(PeerClaim {
                    claim_id: event.claim_id.clone(),
                    generation: event.generation,
                    via: event.via,
                    deadline: event.deadline.clone(),
                });
                next.not_before = None;
            })?;
        }
        Ok(())
    }

    fn lapsed(&mut self, event: &PeerEventMessageClaimLapsed) -> Result<()> {
        self.known(&event.recipient)?;
        if ms(&event.not_before) < ms(&event.at) {
            return self.invalid("notBefore is before the lapse");
        }
        let mut held = self.draft.live_deliveries(&event.recipient);
        held.retain(|(_, delivery)| {
            delivery.state == PeerDeliveryState::Claimed
                && delivery.claim.as_ref().is_some_and(|claim| claim.claim_id == event.claim_id)
        });
        if held.is_empty() {
            return self.refuse(ErrorCode::PeerStale, "no delivery holds this claim", json!({}));
        }
        for (message_id, delivery) in held {
            self.lapse(&message_id, &delivery, event.may_have_reached, Some(&event.not_before))?;
        }
        Ok(())
    }

    /// Each listed delivery must be held under this claim and generation, unexpired.
    fn received(&mut self, event: &PeerEventMessageReceived) -> Result<()> {
        self.current(&event.recipient, event.generation)?;
        if has_repeats(&event.message_ids) {
            return self.invalid("a message is listed twice");
        }
        for message_id in &event.message_ids {
            let (_, delivery) = self.delivery(message_id, &event.recipient)?;
            let claim = delivery.claim.as_ref().filter(|claim| {
                delivery.state == PeerDeliveryState::Claimed
                    && claim.claim_id == event.claim_id
                    && claim.generation == event.generation
            });
            let Some(claim) = claim else {
                return self.refuse(
                    ErrorCode::PeerStale,
                    "the claim is unknown, lapsed or of another generation",
                    json!({ "messageId": message_id }),
                );
            };
            if ms(&claim.deadline) <= ms(&event.at) {
                return self.refuse(
                    ErrorCode::PeerStale,
                    "the claim's deadline has passed",
                    json!({ "messageId": message_id, "deadline": claim.deadline }),
                );
            }
            let via = claim.via;
            self.shift(message_id, &delivery, PeerDeliveryState::Received, |next| {
                next.received_via = Some(via);
                next.claim = None;
            })?;
        }
        Ok(())
    }

    fn acknowledged(&mut self, event: &PeerEventMessageAcknowledged) -> Result<()> {
        self.current(&event.recipient, event.generation)?;
        if has_repeats(&event.message_ids) {
            return self.invalid("a message is acknowledged twice");
        }
        for message_id in &event.message_ids {
            let (_, delivery) = self.delivery(message_id, &event.recipient)?;
            if delivery.state != PeerDeliveryState::Received {
                return self.refuse(
                    ErrorCode::PeerState,
                    &format!("the delivery is {}", delivery.state),
                    json!({ "messageId": message_id, "state": delivery.state.as_str() }),
                );
            }
            self.shift(message_id, &delivery, PeerDeliveryState::Acknowledged, |_| {})?;
        }
        Ok(())
    }

    fn cancelled(&mut self, event: &PeerEventMessageCancelled) -> Result<()> {
        let message = self.message(&event.message_id)?;
        if event.by == PeerCancelledBy::Operator && event.principal_id.as_deref().is_none_or(str::is_empty) {
            return self.invalid("an operator's cancel names the operator");
        }
        let mut targets = Vec::new();
        if let Some(recipients) = &event.recipients {
            if has_repeats(recipients) {
                return self.invalid("a recipient is listed twice");
            }
            for recipient in recipients {
                targets.push(self.delivery(&event.message_id, recipient)?.1);
            }
            for delivery in &targets {
                self.still_live(delivery, true)?;
            }
        } else {
            targets.extend(
                message
                    .deliveries
                    .values()
                    .filter(|d| is_live_peer_delivery(d.state))
                    .cloned(),
            );
            if targets.is_empty() {
                let states: Vec<_> = message.deliveries.values().map(|d| d.state.as_str()).collect();
                return self.refuse(
                    ErrorCode::PeerState,
                    "every delivery is already received or ended",
                    json!({ "states": states }),
                );
            }
        }
        for delivery in &targets {
            self.shift(&event.message_id, delivery, PeerDeliveryState::Cancelled, |next| {
                next.cancelled_by = Some(event.by);
                next.claim = None;
            })?;
        }
        Ok(())
    }

    fn expired(&mut self, event: &PeerEventMessageExpired) -> Result<()> {
        let message = self.message(&event.message_id)?;
        let expires_at = &message.envelope.expires_at;
        if ms(expires_at) > ms(&event.at) {
            return self.refuse(
                ErrorCode::PeerState,
                "the message has not expired yet",
                json!({ "expiresAt": expires_at }),
            );
        }
        if has_repeats(&event.recipients) {
            return self.invalid("a recipient is listed twice");
        }
        for recipient in &event.recipients {
            let (_, delivery) = self.delivery(&event.message_id, recipient)?;
            self.still_live(&delivery, true)?;
            self.shift(&event.message_id, &delivery, PeerDeliveryState::Expired, |next| {
                next.claim = None;
            })?;
        }
        Ok(())
    }

    fn undeliverable(&mut self, event: &PeerEventMessageUndeliverable) -> Result<()> {
        let (_, delivery) = self.delivery(&event.message_id, &event.recipient)?;
        self.still_live(&delivery, false)?;
        self.shift(&event.message_id, &delivery, PeerDeliveryState::Undeliverable, |next| {
            next.undeliverable_reason = Some(event.reason);
            next.claim = None;
        })
    }

    fn failed(&mut self, event: &PeerEventMessageFailed) -> Result<()> {
        let (_, delivery) = self.delivery(&event.message_id, &event.recipient)?;
        if delivery.state != PeerDeliveryState::Pending {
            return self.refuse(
                ErrorCode::PeerState,
                &format!("only a pending delivery fails, not a {} one", delivery.state),
                json!({ "state": delivery.state.as_str() }),
            );
        }
        if self.limits.is_some_and(|limits| delivery.attempts < limits.max_delivery_attempts) {
            return self.refuse(
                ErrorCode::PeerState,
                "the delivery still has attempts left",
                json!({ "attempts": delivery.attempts }),
            );
        }
        self.shift(&event.message_id, &delivery, PeerDeliveryState::Failed, |_| {})
    }

    // ---------------------------------------------------------------- helpers

    fn known(&self, participant_id: &str) -> Result<Arc<PeerParticipant>> {
        match self.draft.participant(participant_id) {
            Some(participant) => Ok(participant.clone()),
            None => self.refuse(
                ErrorCode::PeerNotFound,
                "no such peer",
                json!({ "participantId": participant_id }),
            ),
        }
    }

    fn open(&self, participant_id: &str) -> Result<Arc<PeerParticipant>> {
        let participant = self.known(participant_id)?;
        if participant.state == PeerParticipantState::Closed {
            return self.refuse(
                ErrorCode::PeerClosed,
                "the participant is closed",
                json!({ "participantId": participant_id }),
            );
        }
        Ok(participant)
    }

    /// An open participant whose current generation is `generation`.
    fn current(&self, participant_id: &str, generation: i64) -> Result<Arc<PeerParticipant>> {
        let participant = self.open(participant_id)?;
        if participant.generation != generation {
            return self.refuse(
                ErrorCode::PeerStale,
                "a newer generation holds this participant",
                json!({ "generation": generation, "current": participant.generation }),
            );
        }
        Ok(participant)
    }

    fn message(&self, message_id: &str) -> Result<Arc<PeerMessageRecord>> {
        match self.draft.message(message_id) {
            Some(message) => Ok(message.clone()),
            None => self.no_such_message(message_id),
        }
    }

    fn no_such_message<T>(&self, message_id: &str) -> Result<T> {
        self.refuse(
            ErrorCode::PeerNotFound,
            "no such message",
            json!({ "messageId": message_id }),
        )
    }

    fn delivery(&self, message_id: &str, recipient: &str) -> Result<(Arc<PeerMessageRecord>, PeerDelivery)> {
        let message = self.message(message_id)?;
        match message.deliveries.get(recipient).cloned() {
            Some(delivery) => Ok((message, delivery)),
            None => self.no_such_message(message_id),
        }
    }

    fn still_live(&self, delivery: &PeerDelivery, name_it: bool) -> Result<()> {
        if is_live_peer_delivery(delivery.state) {
            return Ok(());
        }
        let state = delivery.state.as_str();
        self.refuse(
            ErrorCode::PeerState,
            &format!("the delivery is already {state}"),
            if name_it {
                json!({ "participantId": delivery.recipient, "state": state })
            } else {
                json!({ "state": state })
            },
        )
    }

    fn lapse(
        &mut self,
        message_id: &str,
        delivery: &PeerDelivery,
        may_have_reached: bool,
        not_before: Option<&str>,
    ) -> Result<()> {
        self.shift(message_id, delivery, PeerDeliveryState::Pending, |next| {
            next.claim = None;
            next.not_before = not_before.map(str::to_owned);
            if may_have_reached {
                next.redelivery = Some(true);
            }
        })
    }

    /// Move one delivery along an allowed edge, with `changes`.
    fn shift(
        &mut self,
        message_id: &str,
        delivery: &PeerDelivery,
        state: PeerDeliveryState,
        changes: impl FnOnce(&mut PeerDelivery),
    ) -> Result<()> {
        if !peer_delivery_transitions(delivery.state).contains(&state) {
            return self.refuse(
                ErrorCode::PeerState,
                &format!("a {} delivery cannot become {state}", delivery.state),
                json!({ "state": delivery.state.as_str() }),
            );
        }
        let mut next = delivery.clone();
        changes(&mut next);
        next.state = state;
        next.updated_at = self.at.to_owned();
        if is_terminal_peer_delivery(state) {
            next.claim = None;
        }
        self.draft.set_delivery(message_id, next, self.at);
        Ok(())
    }

    fn admission_limits(&mut self, event: &PeerEventMessageAdmitted, sender: &str, limits: &PeerLimits) -> Result<()> {
        let envelope = &event.envelope;
        let over = |count: usize, limit: i64| i64::try_from(count).unwrap_or(i64::MAX) > limit;
        if over(envelope.recipients.len(), limits.max_fan_out) {
            return self.limit_reached("maxFanOut", json!({}));
        }
        if peer_body_bytes(&envelope.body) > limits.max_body_bytes {
            return self.limit_reached("maxBodyBytes", json!({}));
        }
        if over(envelope.artifact_refs.len(), limits.max_artifact_refs) {
            return self.limit_reached("maxArtifactRefs", json!({}));
        }
        let (created, expires, now) = (ms(&envelope.created_at), ms(&envelope.expires_at), ms(&event.at));
        if expires - created > limits.ttl_ms as f64 {
            return self.limit_reached("ttlMs", json!({}));
        }
        // A writer admits a message it created now, that has not expired yet.
        if created > now {
            return self.invalid("the message was created after its admission");
        }
        if expires <= now {
            return self.invalid("the message expired before its admission");
        }
        if self.draft.state.admitted_count >= limits.max_messages_per_scope {
            return self.limit_reached("maxMessagesPerScope", json!({}));
        }
        let recent = self
            .draft
            .state
            .messages
            .values()
            .filter(|message| {
                let admitted = message.admitted_at.as_deref().unwrap_or(&message.envelope.created_at);
                message.envelope.sender.participant_id == sender && ms(admitted) > now - 60_000.0
            })
            .count();
        if over(recent + 1, limits.sends_per_minute) {
            return self.limit_reached("sendsPerMinute", json!({}));
        }
        for recipient in &envelope.recipients {
            if over(self.draft.depth(recipient) + 1, limits.mailbox_depth) {
                return self.limit_reached("mailboxDepth", json!({ "participantId": recipient }));
            }
        }
        Ok(())
    }
}

/// It grants `receive` and its session can take messages.
fn receives(participant: &PeerParticipant) -> bool {
    participant.can.contains(&PeerAction::Receive) && participant.delivery_mode != PeerDeliveryMode::None
}
