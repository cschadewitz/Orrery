//! JSON-RPC errors (`RequestError` in the SDK).

use std::fmt;

use orrery_base::OrreryError;
use serde_json::{Map, Value, json};

/// An error answer to a request, whichever side made it. A handler returns one, as an
/// [`OrreryError::foreign`], to say exactly what the other side is told.
#[derive(Debug, Clone, PartialEq)]
pub struct RequestError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl RequestError {
    pub fn new(code: i64, message: impl Into<String>, data: Option<Value>) -> Self {
        Self {
            code,
            message: message.into(),
            data,
        }
    }

    /// Invalid JSON was received by the server.
    pub fn parse_error() -> Self {
        Self::new(-32700, "Parse error", None)
    }

    /// The JSON sent is not a valid request. `additional` is added to the message after a colon.
    pub fn invalid_request(data: Option<Value>, additional: Option<&str>) -> Self {
        Self::new(-32600, with_additional("Invalid request", additional), data)
    }

    pub fn method_not_found(method: &str) -> Self {
        Self::new(
            -32601,
            format!("\"Method not found\": {method}"),
            Some(json!({ "method": method })),
        )
    }

    pub fn invalid_params(data: Option<Value>) -> Self {
        Self::new(-32602, "Invalid params", data)
    }

    pub fn internal_error(data: Option<Value>) -> Self {
        Self::new(-32603, "Internal error", data)
    }

    pub fn request_cancelled() -> Self {
        Self::new(-32800, "Request cancelled", None)
    }

    pub fn auth_required(data: Option<Value>) -> Self {
        Self::new(-32000, "Authentication required", data)
    }

    pub fn resource_not_found(uri: Option<&str>) -> Self {
        Self::new(
            -32002,
            with_additional("Resource not found", uri),
            uri.map(|uri| json!({ "uri": uri })),
        )
    }

    /// `{ code, message, data }`, as the wire has it.
    pub fn to_json(&self) -> Value {
        let mut error = Map::new();
        error.insert("code".into(), self.code.into());
        error.insert("message".into(), self.message.clone().into());
        if let Some(data) = &self.data {
            error.insert("data".into(), data.clone());
        }
        Value::Object(error)
    }
}

fn with_additional(message: &str, additional: Option<&str>) -> String {
    match additional {
        Some(additional) if !additional.is_empty() => format!("{message}: {additional}"),
        _ => message.to_owned(),
    }
}

impl fmt::Display for RequestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RequestError {}

impl From<RequestError> for OrreryError {
    fn from(error: RequestError) -> Self {
        OrreryError::foreign(error)
    }
}
