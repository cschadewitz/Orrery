//! packages/protocol/src/errors.ts `ProtocolFault`, and packages/daemon/src/auth/errors.ts.

use orrery_base::{JsonObject, OrreryError};

/// A refusal the protocol itself makes, before or instead of the runtime.
#[derive(Clone, Debug, PartialEq)]
pub struct ProtocolFault {
    pub code: String,
    pub message: String,
    pub details: Option<JsonObject>,
}

impl std::fmt::Display for ProtocolFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for ProtocolFault {}

pub fn protocol_fault(code: &str, message: impl Into<String>) -> OrreryError {
    OrreryError::foreign(ProtocolFault {
        code: code.to_owned(),
        message: message.into(),
        details: None,
    })
}

pub fn auth_required() -> OrreryError {
    protocol_fault("AUTH_REQUIRED", "authentication required")
}
pub fn auth_forbidden() -> OrreryError {
    protocol_fault("AUTH_FORBIDDEN", "not permitted")
}

/// `error.code` of either kind of error, as a client reads it.
#[cfg(test)]
pub fn code_of(error: &OrreryError) -> String {
    match error.downcast_ref::<ProtocolFault>() {
        Some(fault) => fault.code.clone(),
        None => error.code().to_string(),
    }
}
