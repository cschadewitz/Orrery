//! The protocol's own refusals, for the methods of this crate.

use orrery_base::{Json, JsonObject, OrreryError, Result};
use orrery_js::json::{from_value, to_value};
use orrery_protocol::errors::{ProtocolFault, ProtocolOnlyErrorCode};
use serde::Serialize;
use serde::de::DeserializeOwned;

/// `new ProtocolFault(code, message, details)`. `details` is an object.
pub(crate) fn fault(code: ProtocolOnlyErrorCode, message: impl Into<String>, details: Json) -> OrreryError {
    let fault = ProtocolFault::new(code, message);
    match details {
        Json::Object(details) => fault.with_details(details).into(),
        _ => fault.into(),
    }
}

/// `new ProtocolFault("PROTOCOL_MESSAGE", message)`.
pub(crate) fn refused(message: &str) -> OrreryError {
    ProtocolFault::new(ProtocolOnlyErrorCode::ProtocolMessage, message).into()
}

/// `error.code`, whether the error is the protocol's own or the engine's; empty for one that has none.
pub(crate) fn code_of(error: &OrreryError) -> &str {
    match ProtocolFault::of(error) {
        Some(fault) => fault.code.as_str(),
        None if error.is_orrery() => error.code().as_str(),
        None => "",
    }
}

/// `value` with more fields. A field that is there already is replaced.
pub(crate) fn merged(value: Json, more: Option<&JsonObject>) -> Json {
    match value {
        Json::Object(mut fields) => {
            fields.extend(
                more.into_iter()
                    .flatten()
                    .map(|(key, value)| (key.clone(), value.clone())),
            );
            Json::Object(fields)
        }
        other => other,
    }
}

/// `value` as another type with the same JSON form: the protocol has types of its own for some of what
/// the model has.
pub(crate) fn recast<T: Serialize, U: DeserializeOwned>(value: &T) -> Result<U> {
    from_value(to_value(value)).map_err(OrreryError::foreign)
}
