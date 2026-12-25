//! The one time format of the peer contract (ADR 0013): every time in the mailbox journal, the
//! envelope, a delivery, a participant and a capability token's claims is an ISO 8601 date-time
//! with an explicit offset, as `toISOString` writes it.

/// `Date.parse(iso)`, `NaN` included, so that comparisons with a time that does not parse are
/// false as they are in JavaScript.
pub fn ms(iso: &str) -> f64 {
    orrery_js::date::parse(iso).map_or(f64::NAN, |ms| ms as f64)
}
