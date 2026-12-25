//! Reads over a folded scope (ADR 0013): the queries the mailbox service, the sweeper and the
//! operator read model share, so "what is claimable", "how deep is a mailbox" and "who may see
//! whom" have one answer. Pure; times are passed in, never read from a clock.

use std::sync::Arc;

use indexmap::IndexMap;

use orrery_model::{PeerDelivery, PeerDeliveryState, PeerParticipant, PeerPriority};

use super::delivery::is_live_peer_delivery;
use super::reducer::{PeerIdempotencyRecord, PeerMessageRecord, PeerScopeState};
use super::time::ms;

#[derive(Clone, Debug)]
pub struct PeerQueuedDelivery {
    pub message: Arc<PeerMessageRecord>,
    pub delivery: PeerDelivery,
}

/// The groups two participants share, in `a`'s order. Sharing none means they cannot see each other.
pub fn shared_peer_groups(a: &PeerParticipant, b: &PeerParticipant) -> Vec<String> {
    a.groups
        .iter()
        .filter(|group| b.groups.contains(group))
        .cloned()
        .collect()
}

/// Whether `participant_id` sent `message` or is one of its recipients.
pub fn peer_message_involves(message: &PeerMessageRecord, participant_id: &str) -> bool {
    message.envelope.sender.participant_id == participant_id || message.deliveries.contains_key(participant_id)
}

/// A recipient's live deliveries (`pending` or `claimed`), in its own sequence order.
pub fn live_peer_deliveries(state: &PeerScopeState, recipient: &str) -> Vec<PeerQueuedDelivery> {
    let mut out: Vec<_> = state
        .messages
        .values()
        .filter_map(|message| {
            let delivery = message.deliveries.get(recipient)?;
            is_live_peer_delivery(delivery.state).then(|| PeerQueuedDelivery {
                message: message.clone(),
                delivery: delivery.clone(),
            })
        })
        .collect();
    out.sort_by_key(|entry| entry.delivery.seq);
    out
}

/// What the queries need to know of the limits: a delivery with its attempts spent is no longer
/// claimable.
#[derive(Clone, Copy, Debug, Default)]
pub struct PeerQueryOptions {
    /// `limits.max_delivery_attempts`. `None`: attempts are not counted.
    pub max_delivery_attempts: Option<i64>,
}

fn spent(delivery: &PeerDelivery, options: PeerQueryOptions) -> bool {
    options
        .max_delivery_attempts
        .is_some_and(|most| delivery.attempts >= most)
}

/// What a claim may hand out at `now`, in the order it hands it out: pending, past any backoff, not
/// expired, with attempts left; `high` priority first, then the recipient's own sequence. A
/// delivery whose attempts are spent is the sweeper's (`due_peer_sweep(..).failed`), not a claim's,
/// so it never blocks the queue behind it.
pub fn claimable_peer_deliveries(
    state: &PeerScopeState,
    recipient: &str,
    now: i64,
    options: PeerQueryOptions,
) -> Vec<PeerQueuedDelivery> {
    let now = now as f64;
    let mut out = live_peer_deliveries(state, recipient);
    out.retain(|PeerQueuedDelivery { message, delivery }| {
        delivery.state == PeerDeliveryState::Pending
            && !spent(delivery, options)
            && delivery.not_before.as_deref().is_none_or(|at| ms(at) <= now)
            && ms(&message.envelope.expires_at) > now
    });
    out.sort_by_key(|entry| {
        (
            entry.message.envelope.priority != PeerPriority::High,
            entry.delivery.seq,
        )
    });
    out
}

/// What the sweeper owes a scope at `now`: live deliveries past their message's time, claims past
/// their deadline, and pending deliveries whose attempts are spent (with `max_delivery_attempts`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PeerSweep {
    /// By message: the recipients whose delivery outlived the message's time to live.
    pub expired: IndexMap<String, Vec<String>>,
    /// Claims past their deadline, by recipient and claim id (one entry per claim).
    pub lapsed: Vec<PeerSweptClaim>,
    /// Pending deliveries with no attempts left, each owed a `message.failed`.
    pub failed: Vec<PeerSweptDelivery>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerSweptClaim {
    pub recipient: String,
    pub claim_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerSweptDelivery {
    pub message_id: String,
    pub recipient: String,
}

pub fn due_peer_sweep(state: &PeerScopeState, now: i64, options: PeerQueryOptions) -> PeerSweep {
    let now = now as f64;
    let mut sweep = PeerSweep::default();
    for message in state.messages.values() {
        let message_id = &message.envelope.message_id;
        let over = ms(&message.envelope.expires_at) <= now;
        for delivery in message.deliveries.values() {
            if !is_live_peer_delivery(delivery.state) {
                continue;
            }
            let recipient = delivery.recipient.clone();
            if over {
                sweep.expired.entry(message_id.clone()).or_default().push(recipient);
            } else if delivery.state == PeerDeliveryState::Pending && spent(delivery, options) {
                sweep.failed.push(PeerSweptDelivery {
                    message_id: message_id.clone(),
                    recipient,
                });
            } else if let Some(claim) = &delivery.claim
                && ms(&claim.deadline) <= now
            {
                let lapsed = PeerSweptClaim {
                    recipient,
                    claim_id: claim.claim_id.clone(),
                };
                if !sweep.lapsed.contains(&lapsed) {
                    sweep.lapsed.push(lapsed);
                }
            }
        }
    }
    sweep
}

/// The idempotency record `sender` holds for `key` at `now`, or `None` when the key is free: never
/// used, or its message ended more than its retention ago.
pub fn held_peer_idempotency_key<'a>(
    state: &'a PeerScopeState,
    sender: &str,
    key: &str,
    now: i64,
) -> Option<&'a PeerIdempotencyRecord> {
    held_key(state.idempotency.get(sender)?, key, now as f64)
}

/// A key still held at `now`: its message is live, or ended less than its retention ago.
pub(super) fn held_key<'a>(
    keys: &'a IndexMap<String, PeerIdempotencyRecord>,
    key: &str,
    now: f64,
) -> Option<&'a PeerIdempotencyRecord> {
    keys.get(key)
        .filter(|record| !record.forget_after.as_deref().is_some_and(|at| ms(at) <= now))
}

/// When the sweeper next has something to do after `now`, or `None` when nothing is live.
pub fn next_peer_sweep_at(state: &PeerScopeState, now: i64) -> Option<i64> {
    let mut next: Option<i64> = None;
    let mut consider = |at: &str| {
        if let Some(at) = orrery_js::date::parse(at)
            && at > now
            && next.is_none_or(|next| at < next)
        {
            next = Some(at);
        }
    };
    for message in state.messages.values() {
        for delivery in message.deliveries.values() {
            if !is_live_peer_delivery(delivery.state) {
                continue;
            }
            consider(&message.envelope.expires_at);
            if let Some(claim) = &delivery.claim {
                consider(&claim.deadline);
            }
            if let Some(at) = &delivery.not_before {
                consider(at);
            }
        }
    }
    next
}
