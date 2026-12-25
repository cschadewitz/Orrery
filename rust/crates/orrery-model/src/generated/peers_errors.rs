//! Generated from packages/core/src/peers/errors.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;

pub const PEER_ERROR_CODES: &[&str] = &[
    "PEER_UNAVAILABLE",
    "PEER_FORBIDDEN",
    "PEER_NOT_FOUND",
    "PEER_STALE",
    "PEER_CLOSED",
    "PEER_LIMIT",
    "PEER_IDEMPOTENCY_CONFLICT",
    "PEER_STATE",
    "PEER_UNSUPPORTED",
    "PEER_INVALID",
    "PEER_TOKEN_INVALID",
];

orrery_schema::string_enum! {
    pub enum PeerErrorCode {
        PeerUnavailable = "PEER_UNAVAILABLE",
        PeerForbidden = "PEER_FORBIDDEN",
        PeerNotFound = "PEER_NOT_FOUND",
        PeerStale = "PEER_STALE",
        PeerClosed = "PEER_CLOSED",
        PeerLimit = "PEER_LIMIT",
        PeerIdempotencyConflict = "PEER_IDEMPOTENCY_CONFLICT",
        PeerState = "PEER_STATE",
        PeerUnsupported = "PEER_UNSUPPORTED",
        PeerInvalid = "PEER_INVALID",
        PeerTokenInvalid = "PEER_TOKEN_INVALID",
    }
}

/// `PeerErrorCodeSchema`
pub static PEER_ERROR_CODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2197);
