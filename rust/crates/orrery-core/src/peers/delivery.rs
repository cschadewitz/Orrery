//! One message's delivery to one recipient (ADR 0013, "Per-recipient delivery states").

use super::PeerDeliveryState;

/// States a delivery never leaves. `received` is not one: it may still be acknowledged.
pub const PEER_TERMINAL_DELIVERY_STATES: &[PeerDeliveryState] = &[
    PeerDeliveryState::Acknowledged,
    PeerDeliveryState::Expired,
    PeerDeliveryState::Cancelled,
    PeerDeliveryState::Undeliverable,
    PeerDeliveryState::Failed,
];

/// States that count against the recipient's mailbox depth.
pub const PEER_LIVE_DELIVERY_STATES: &[PeerDeliveryState] = &[PeerDeliveryState::Pending, PeerDeliveryState::Claimed];

pub fn is_terminal_peer_delivery(state: PeerDeliveryState) -> bool {
    PEER_TERMINAL_DELIVERY_STATES.contains(&state)
}

/// `PEER_LIVE_DELIVERY_STATES.includes(state)`.
pub fn is_live_peer_delivery(state: PeerDeliveryState) -> bool {
    PEER_LIVE_DELIVERY_STATES.contains(&state)
}
