//! Text helpers for service URLs.

/// `value` without the `/` characters at its end (#1314): one walk, whatever its length. It changes
/// nothing else, so an endpoint keeps the identity it was configured with.
pub fn without_trailing_slashes(value: &str) -> &str {
    value.trim_end_matches('/')
}
