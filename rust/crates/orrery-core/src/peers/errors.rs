//! The typed refusals of peer collaboration (ADR 0013). A caller branches on the code and never on
//! the message.
//!
//! Two rules hold for every code:
//! - **Hidden equals missing.** A participant or message the caller may not see is
//!   `PEER_NOT_FOUND`, exactly as one that does not exist: same code, same message, same details.
//! - **A limit is named.** `PEER_LIMIT` carries `details.limit`, the limit's name.

use orrery_base::ErrorCode;

pub const PEER_ERROR_CODES: &[ErrorCode] = &[
    ErrorCode::PeerUnavailable,
    ErrorCode::PeerForbidden,
    ErrorCode::PeerNotFound,
    ErrorCode::PeerStale,
    ErrorCode::PeerClosed,
    ErrorCode::PeerLimit,
    ErrorCode::PeerIdempotencyConflict,
    ErrorCode::PeerState,
    ErrorCode::PeerUnsupported,
    ErrorCode::PeerInvalid,
    ErrorCode::PeerTokenInvalid,
];

pub fn is_peer_error_code(code: &ErrorCode) -> bool {
    PEER_ERROR_CODES.contains(code)
}
