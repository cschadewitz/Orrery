//! The protocol's own refusals, for the methods of this crate.

use orrery_auth::stand_in::ProtocolFault;
use orrery_base::{Json, JsonObject, OrreryError, Result};
use orrery_js::json::{from_value, to_value};
use serde::Serialize;
use serde::de::DeserializeOwned;

/// `new ProtocolFault(code, message, details)`. `details` is an object.
pub(crate) fn fault(code: &'static str, message: impl Into<String>, details: Json) -> OrreryError {
    let Json::Object(details) = details else {
        return ProtocolFault::new(code, message).into();
    };
    ProtocolFault {
        details: Some(details),
        ..ProtocolFault::new(code, message)
    }
    .into()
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

/// `value` as another type with the same JSON form. It goes away with the stand-ins that some
/// crates still have for the generated types.
pub(crate) fn recast<T: Serialize, U: DeserializeOwned>(value: &T) -> Result<U> {
    from_value(to_value(value)).map_err(OrreryError::foreign)
}
