//! packages/protocol/src/errors.ts `ProtocolFault`, and packages/daemon/src/auth/errors.ts.

use orrery_base::{Json, JsonObject, OrreryError, json};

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthFailureCode {
    AuthRequired,
    AuthInvalid,
    AuthForbidden,
}

/// `authError(code)`: the error object of a refusal's envelope.
pub fn auth_error(code: AuthFailureCode) -> Json {
    let (code, message) = match code {
        AuthFailureCode::AuthRequired => ("AUTH_REQUIRED", "authentication required"),
        AuthFailureCode::AuthInvalid => ("AUTH_INVALID", "invalid credentials"),
        AuthFailureCode::AuthForbidden => ("AUTH_FORBIDDEN", "not permitted"),
    };
    json!({ "code": code, "message": message })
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
