//! The peer message envelope, version 1 (ADR 0013, "Envelope and delivery lifecycle").

/// UTF-8 length, the unit every body limit counts in.
pub fn peer_body_bytes(body: &str) -> i64 {
    i64::try_from(orrery_js::string::byte_len(body)).unwrap_or(i64::MAX)
}
