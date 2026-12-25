//! One message's delivery to one recipient (ADR 0013, "Per-recipient delivery states").

use orrery_model::{PEER_LIVE_DELIVERY_STATES, PEER_TERMINAL_DELIVERY_STATES, PeerDeliveryState};

/// Whether nothing can follow `state`.
pub fn is_terminal_peer_delivery(state: PeerDeliveryState) -> bool {
    PEER_TERMINAL_DELIVERY_STATES.contains(&state.as_str())
}

/// Whether a delivery in `state` still counts against its recipient's mailbox.
pub fn is_live_peer_delivery(state: PeerDeliveryState) -> bool {
    PEER_LIVE_DELIVERY_STATES.contains(&state.as_str())
}
