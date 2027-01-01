//! What authoring says no with.

use orrery_base::{ErrorCode, OrreryError};
use orrery_protocol::{ProtocolFault, ProtocolOnlyErrorCode};

/// What was asked for cannot be done.
pub(crate) fn invalid(message: impl AsRef<str>) -> OrreryError {
    OrreryError::new(ErrorCode::ConfigInvalid, message)
}

/// What it was asked for has changed since.
pub(crate) fn stale(message: impl Into<String>) -> OrreryError {
    ProtocolFault::new(ProtocolOnlyErrorCode::ConfigStale, message).into()
}

/// `1 validation error`, `2 validation errors`.
pub(crate) fn plural(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

/// The word for one, or the word for any other number.
pub(crate) fn one_or(count: usize, one: &'static str, many: &'static str) -> &'static str {
    if count == 1 { one } else { many }
}
