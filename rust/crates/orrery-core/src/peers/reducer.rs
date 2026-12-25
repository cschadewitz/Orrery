//! The mailbox journal's fold (ADR 0013): the state a scope's journal replays to, and the refusal
//! of reserved kinds. `apply.rs` has the reducer with the full rules.
//!
//! Applying an event never changes the state it is given, so a reader may keep a state, fold more
//! events onto it later, and get exactly what a replay of the whole journal gives. The maps are
//! shared until one changes. Times come from the events, never a clock.

use std::sync::Arc;

use indexmap::IndexMap;
use orrery_base::{ErrorCode, OrreryError, Result, json};

use super::participant::{PEER_SUPPORTED_BINDING_KINDS, PEER_SUPPORTED_DELIVERY_MODES, PeerBindingKind, binding_kind};
use super::scope::{PEER_SUPPORTED_SCOPE_KINDS, scope_kind};
use super::{PeerBinding, PeerDelivery, PeerDeliveryMode, PeerEnvelope, PeerEvent, PeerParticipant, PeerScope};

/// One message and its deliveries, by recipient.
#[derive(Clone, Debug, PartialEq)]
pub struct PeerMessageRecord {
    pub envelope: Arc<PeerEnvelope>,
    pub deliveries: IndexMap<String, PeerDelivery>,
    /// ISO 8601: when the journal admitted it (its `message.admitted` event's `at`).
    pub admitted_at: Option<String>,
    /// ISO 8601: when no delivery was live any more (each one received or terminal), from which its
    /// idempotency key is kept.
    pub ended_at: Option<String>,
}

/// An idempotency key: the message it admitted and that message's content hash. Held while the
/// message is live and until `forget_after`; a key past it is free for new content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerIdempotencyRecord {
    pub message_id: String,
    pub content_hash: String,
    /// How long it is held after its message ends, as its `message.admitted` event recorded.
    pub retention_ms: i64,
    /// ISO 8601: `retention_ms` after its message ended. Absent while the message is live.
    pub forget_after: Option<String>,
}

/// The empty state is `PeerScopeState::default()`. A clone is cheap: the maps are shared.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PeerScopeState {
    /// The `seq` the next event must carry.
    pub next_seq: i64,
    /// Set by `scope.opened`, the first event.
    pub scope: Option<PeerScope>,
    pub participants: Arc<IndexMap<String, Arc<PeerParticipant>>>,
    pub messages: Arc<IndexMap<String, Arc<PeerMessageRecord>>>,
    /// Each recipient's next sequence number.
    pub next_recipient_seq: Arc<IndexMap<String, i64>>,
    /// Idempotency keys, by sender participant id and key.
    pub idempotency: Arc<IndexMap<String, Arc<IndexMap<String, PeerIdempotencyRecord>>>>,
    /// Messages admitted over the scope's life, for `max_messages_per_scope`.
    pub admitted_count: i64,
    /// ISO 8601: the last event's `at`. Event time never goes backwards.
    pub last_at: Option<String>,
}

/// `event.type`.
pub fn peer_event_type(event: &PeerEvent) -> &'static str {
    match event {
        PeerEvent::ScopeOpened(_) => "scope.opened",
        PeerEvent::ParticipantRegistered(_) => "participant.registered",
        PeerEvent::ParticipantGeneration(_) => "participant.generation",
        PeerEvent::ParticipantClosed(_) => "participant.closed",
        PeerEvent::MessageAdmitted(_) => "message.admitted",
        PeerEvent::MessageClaimed(_) => "message.claimed",
        PeerEvent::MessageClaimLapsed(_) => "message.claim-lapsed",
        PeerEvent::MessageReceived(_) => "message.received",
        PeerEvent::MessageAcknowledged(_) => "message.acknowledged",
        PeerEvent::MessageCancelled(_) => "message.cancelled",
        PeerEvent::MessageExpired(_) => "message.expired",
        PeerEvent::MessageUndeliverable(_) => "message.undeliverable",
        PeerEvent::MessageFailed(_) => "message.failed",
    }
}

macro_rules! each_event {
    ($event:expr, $body:ident => $out:expr) => {
        match $event {
            PeerEvent::ScopeOpened($body) => $out,
            PeerEvent::ParticipantRegistered($body) => $out,
            PeerEvent::ParticipantGeneration($body) => $out,
            PeerEvent::ParticipantClosed($body) => $out,
            PeerEvent::MessageAdmitted($body) => $out,
            PeerEvent::MessageClaimed($body) => $out,
            PeerEvent::MessageClaimLapsed($body) => $out,
            PeerEvent::MessageReceived($body) => $out,
            PeerEvent::MessageAcknowledged($body) => $out,
            PeerEvent::MessageCancelled($body) => $out,
            PeerEvent::MessageExpired($body) => $out,
            PeerEvent::MessageUndeliverable($body) => $out,
            PeerEvent::MessageFailed($body) => $out,
        }
    };
}

/// `event.seq`.
pub fn peer_event_seq(event: &PeerEvent) -> i64 {
    each_event!(event, body => body.seq)
}

/// `event.at`.
pub fn peer_event_at(event: &PeerEvent) -> &str {
    each_event!(event, body => &body.at)
}

/// `{ ...draft, seq }`: a writer proposes an event with any `seq`, and the store assigns it under
/// its lock.
#[must_use]
pub fn with_peer_event_seq(mut event: PeerEvent, seq: i64) -> PeerEvent {
    each_event!(&mut event, body => body.seq = seq);
    event
}

/// Fold `events` onto `state` with `apply`.
pub fn fold_peer_events<'a>(
    mut apply: impl FnMut(&PeerScopeState, &PeerEvent) -> Result<PeerScopeState>,
    events: impl IntoIterator<Item = &'a PeerEvent>,
    state: &PeerScopeState,
) -> Result<PeerScopeState> {
    let mut next = state.clone();
    for event in events {
        next = apply(&next, event)?;
    }
    Ok(next)
}

/// Refuse an event that uses a reserved kind: a scope other than `run`, or a principal participant
/// bound to no coordinator thread. They parse, so a journal from a later release is recognised;
/// this release does not implement them, and the refusal is `PEER_UNSUPPORTED`, never a silent
/// accept. A principal participant bound to a coordinator thread, receiving by `pull`, is
/// implemented (#1890).
pub fn assert_peer_event_supported(event: &PeerEvent) -> Result<()> {
    let refuse = |what: String| {
        let (seq, kind) = (peer_event_seq(event), peer_event_type(event));
        Err(OrreryError::new(
            ErrorCode::PeerUnsupported,
            format!("peer journal #{seq} ({kind}): {what} is reserved"),
        )
        .with_details(json!({ "seq": seq, "type": kind })))
    };
    let mode_supported = |mode: PeerDeliveryMode| PEER_SUPPORTED_DELIVERY_MODES.contains(&mode);
    match event {
        PeerEvent::ScopeOpened(event) => {
            let kind = scope_kind(&event.scope);
            if !PEER_SUPPORTED_SCOPE_KINDS.contains(&kind) {
                return refuse(format!("scope kind \"{kind}\""));
            }
        }
        PeerEvent::ParticipantRegistered(event) => {
            let participant = &event.participant;
            let kind: PeerBindingKind = binding_kind(&participant.binding);
            if !PEER_SUPPORTED_BINDING_KINDS.contains(&kind) {
                return refuse(format!("binding kind \"{}\"", kind.as_str()));
            }
            if let PeerBinding::Principal(principal) = &participant.binding
                && principal.thread_id.is_none()
            {
                return refuse("a principal binding with no thread".to_owned());
            }
            if !mode_supported(participant.delivery_mode) {
                return refuse(format!("delivery mode \"{}\"", participant.delivery_mode));
            }
        }
        PeerEvent::ParticipantGeneration(event) if !mode_supported(event.delivery_mode) => {
            return refuse(format!("delivery mode \"{}\"", event.delivery_mode));
        }
        _ => {}
    }
    Ok(())
}
