//! Errors on the wire. A daemon-side `OrreryError` travels with the same stable `code`; the protocol
//! adds the few codes that only make sense between processes.

use std::fmt;

use orrery_base::{ErrorDescription, JsonObject, OrreryError, describe_error};

pub use crate::generated::errors::*;

orrery_schema::string_enum! {
    /// A code that `OrreryError` cannot carry, because the engine never raises it.
    pub enum ProtocolOnlyErrorCode {
        ProtocolVersion = "PROTOCOL_VERSION",
        ProtocolMethod = "PROTOCOL_METHOD",
        ProtocolMessage = "PROTOCOL_MESSAGE",
        InputAnswered = "INPUT_ANSWERED",
        RunNotWaiting = "RUN_NOT_WAITING",
        InputStale = "INPUT_STALE",
        InputOptionUnknown = "INPUT_OPTION_UNKNOWN",
        RunLeasedElsewhere = "RUN_LEASED_ELSEWHERE",
        ConfigStale = "CONFIG_STALE",
        AuthRequired = "AUTH_REQUIRED",
        AuthInvalid = "AUTH_INVALID",
        AuthForbidden = "AUTH_FORBIDDEN",
        RateLimited = "RATE_LIMITED",
        WatchLimited = "WATCH_LIMITED",
    }
}

/// `code` is a `ProtocolOnlyErrorCode` or an `orrery_base::ErrorCode`.
pub fn protocol_error(code: impl AsRef<str>, message: impl Into<String>, details: Option<JsonObject>) -> ProtocolError {
    ProtocolError {
        code: code.as_ref().to_owned(),
        message: message.into(),
        details: details.map(|details| details.into_iter().collect()),
    }
}

/// A failure raised by a method with one of the protocol-only codes.
///
/// `OrreryError` cannot carry them: its `code` is an `ErrorCode`, and `describe_error`, which turns a
/// failure into the error half of a response envelope, only ever produces one of those. So a method
/// that wants to say `INPUT_ANSWERED` rather than `RUN_STATE` raises this, and dispatch asks it for
/// its own shape first. In a `Result` it is `OrreryError::foreign(fault)`, which `?` and `into` make;
/// `ProtocolFault::of` finds it again.
#[derive(Clone, Debug, PartialEq)]
pub struct ProtocolFault {
    pub code: ProtocolOnlyErrorCode,
    pub message: String,
    pub details: Option<JsonObject>,
}

impl ProtocolFault {
    pub fn new(code: ProtocolOnlyErrorCode, message: impl Into<String>) -> Self {
        ProtocolFault {
            code,
            message: message.into(),
            details: None,
        }
    }

    #[must_use]
    pub fn with_details(mut self, details: JsonObject) -> Self {
        self.details = Some(details);
        self
    }

    /// `isProtocolFault(e)`.
    pub fn of(error: &OrreryError) -> Option<&ProtocolFault> {
        error.downcast_ref::<ProtocolFault>()
    }

    /// `toJSON()`.
    pub fn to_error(&self) -> ProtocolError {
        protocol_error(self.code, self.message.clone(), self.details.clone())
    }
}

impl fmt::Display for ProtocolFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ProtocolFault {}

impl From<ProtocolFault> for OrreryError {
    fn from(fault: ProtocolFault) -> Self {
        OrreryError::foreign(fault)
    }
}

impl From<ErrorDescription> for ProtocolError {
    fn from(described: ErrorDescription) -> Self {
        protocol_error(described.code.as_str(), described.message, described.details)
    }
}

/// `isProtocolFault(e) ? e.toJSON() : describeError(e)`: any failure as the error half of a response.
pub fn wire_error(error: &OrreryError) -> ProtocolError {
    match ProtocolFault::of(error) {
        Some(fault) => fault.to_error(),
        None => describe_error(error).into(),
    }
}
