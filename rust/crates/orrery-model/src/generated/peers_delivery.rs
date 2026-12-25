//! Generated from packages/core/src/peers/delivery.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

/// States a delivery never leaves. `received` is not one: it may still be acknowledged.
pub const PEER_TERMINAL_DELIVERY_STATES: &[&str] = &["acknowledged", "expired", "cancelled", "undeliverable", "failed"];

/// States that count against the recipient's mailbox depth.
pub const PEER_LIVE_DELIVERY_STATES: &[&str] = &["pending", "claimed"];

orrery_schema::string_enum! {
    pub enum PeerDeliveryState {
        Pending = "pending",
        Claimed = "claimed",
        Received = "received",
        Acknowledged = "acknowledged",
        Expired = "expired",
        Cancelled = "cancelled",
        Undeliverable = "undeliverable",
        Failed = "failed",
    }
}

orrery_schema::string_enum! {
    /// Why a delivery became `undeliverable`.
    pub enum PeerUndeliverableReason {
        RecipientClosed = "recipient-closed",
        Revoked = "revoked",
        BridgeRefused = "bridge-refused",
    }
}

orrery_schema::string_enum! {
    /// Who cancelled. An operator's cancel is audited with the principal.
    pub enum PeerCancelledBy {
        Sender = "sender",
        Operator = "operator",
    }
}

orrery_schema::string_enum! {
    /// How a message reached its recipient. `steer`: into a running turn (#1854).
    pub enum PeerDeliveredVia {
        Tools = "tools",
        Checkpoint = "checkpoint",
        Steer = "steer",
    }
}

/// An open claim: the generation it was leased to, its id and when it lapses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerClaim {
    pub claim_id: String,
    pub generation: i64,
    pub via: PeerDeliveredVia,
    /// ISO 8601.
    pub deadline: String,
}

/// One recipient's delivery, as the journal's fold holds it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerDelivery {
    pub recipient: String,
    /// The recipient's own sequence, assigned at admission. Claims hand out the lowest first.
    pub seq: i64,
    pub state: PeerDeliveryState,
    /// Claims made so far.
    pub attempts: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claim: Option<PeerClaim>,
    /// ISO 8601: a lapsed claim's backoff; not claimable before it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_before: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub received_via: Option<PeerDeliveredVia>,
    /// Handed over again after a claim that may have reached the agent: a possible duplicate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redelivery: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub undeliverable_reason: Option<PeerUndeliverableReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cancelled_by: Option<PeerCancelledBy>,
    /// ISO 8601.
    pub updated_at: String,
}

impl PeerDelivery {
    /// The fields without a default. The others have theirs.
    pub fn new(recipient: String, seq: i64, state: PeerDeliveryState, attempts: i64, updated_at: String) -> Self {
        Self {
            recipient,
            seq,
            state,
            attempts,
            claim: None,
            not_before: None,
            received_via: None,
            redelivery: None,
            undeliverable_reason: None,
            cancelled_by: None,
            updated_at,
        }
    }
}

/// `PeerDeliveryStateSchema`
pub static PEER_DELIVERY_STATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2188);
/// `PeerUndeliverableReasonSchema`
pub static PEER_UNDELIVERABLE_REASON_SCHEMA: Schema = Schema::at(&super::GRAPH, 2189);
/// `PeerCancelledBySchema`
pub static PEER_CANCELLED_BY_SCHEMA: Schema = Schema::at(&super::GRAPH, 2190);
/// `PeerDeliveredViaSchema`
pub static PEER_DELIVERED_VIA_SCHEMA: Schema = Schema::at(&super::GRAPH, 2191);
/// `PeerClaimSchema`
pub static PEER_CLAIM_SCHEMA: Schema = Schema::at(&super::GRAPH, 2192);
/// `PeerDeliverySchema`
pub static PEER_DELIVERY_SCHEMA: Schema = Schema::at(&super::GRAPH, 2197);
orrery_schema::parsed!(PeerClaim, PEER_CLAIM_SCHEMA);
orrery_schema::parsed!(PeerDelivery, PEER_DELIVERY_SCHEMA);
