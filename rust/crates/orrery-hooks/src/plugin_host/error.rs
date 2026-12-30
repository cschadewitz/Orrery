//! Errors as they cross between the daemon and the plugin host.

use std::fmt;

use orrery_base::error::ThrownKind;
use orrery_base::{Json, OrreryError, json};
use orrery_contracts::agents::host::{is_host_file_missing, mark_host_file_missing};
use orrery_contracts::agents::{OwnedFsFailedWithoutEffect, OwnedFsNotDispatched, OwnedFsTooLarge};
use orrery_schema::ZodError;

/// An `Error` of another class than `OrreryError`, as plugin code threw it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginError {
    pub name: String,
    pub message: String,
}

impl fmt::Display for PluginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for PluginError {}

/// The number by which the host knows what was thrown there: a plugin whose call fails with it gets that very
/// thing, with its class and all that was put on it.
struct Was(u64);

/// The error the host described. A description that makes no sense is an error too, never a success.
pub fn read_error(described: &Json) -> OrreryError {
    let text = |name: &str| described.get(name).and_then(Json::as_str).unwrap_or_default();
    let error = match text("kind") {
        "orrery" => {
            let error = OrreryError::new(text("code"), text("message"));
            match described.get("details") {
                Some(details) => error.with_details(details.clone()),
                None => error,
            }
        }
        "thrown" => OrreryError::thrown(thrown_kind(text("type")), text("text")),
        _ => OrreryError::foreign(PluginError {
            name: text("name").to_owned(),
            message: text("message").to_owned(),
        }),
    };
    let error = match described.get("missing") {
        Some(Json::Bool(true)) => mark_host_file_missing(error),
        _ => error,
    };
    let error = match text("ownedFs") {
        "not-dispatched" => OwnedFsNotDispatched(text("message").to_owned()).into(),
        "too-large" => OwnedFsTooLarge(text("message").to_owned()).into(),
        "without-effect" => OwnedFsFailedWithoutEffect { original: error }.into(),
        // Of a write, one that is not known here leaves open what became of the file.
        _ => error,
    };
    match described.get("was").and_then(Json::as_u64) {
        Some(number) => error.attach(Was(number)),
        None => error,
    }
}

fn thrown_kind(name: &str) -> ThrownKind {
    match name {
        "string" => ThrownKind::String,
        "undefined" => ThrownKind::Undefined,
        "number" => ThrownKind::Number,
        "boolean" => ThrownKind::Boolean,
        _ => ThrownKind::Object,
    }
}

/// What the host makes an error of again.
pub fn write_error(error: &OrreryError) -> Json {
    let mut described = if error.is_orrery() {
        json!({ "kind": "orrery", "code": error.code().as_str(), "message": error.message() })
    } else {
        let name = match error.downcast_ref::<PluginError>() {
            Some(error) => &error.name,
            None if error.downcast_ref::<ZodError>().is_some() => "ZodError",
            None => "Error",
        };
        json!({ "kind": "error", "name": name, "message": error.message() })
    };
    if let Some(details) = error.details() {
        described["details"] = Json::Object(details.clone());
    }
    if is_host_file_missing(error) {
        described["missing"] = Json::Bool(true);
    }
    if let Some(Was(number)) = error.attached() {
        described["was"] = json!(number);
    }
    described
}

#[cfg(test)]
mod tests {
    use orrery_base::ErrorCode;

    use super::*;

    #[test]
    fn an_orrery_error_keeps_its_code_details_and_marks_both_ways() {
        let error = OrreryError::new(ErrorCode::NotSupported, "no").with_details(json!({ "a": 1 }));
        let described = write_error(&mark_host_file_missing(error));
        let back = read_error(&described);
        assert!(back.is(ErrorCode::NotSupported) && is_host_file_missing(&back));
        assert_eq!((back.message(), back.detail("a")), ("no", Some(&json!(1))));
    }

    #[test]
    fn other_errors_keep_their_class_name_and_thrown_values_their_type() {
        let described = json!({ "kind": "error", "name": "TypeError", "message": "x is not a function", "was": 7 });
        assert_eq!(write_error(&read_error(&described)), described);
        let thrown = read_error(&json!({ "kind": "thrown", "type": "string", "text": "stop" }));
        assert!(!thrown.is_orrery());
        assert_eq!(thrown.to_js_string(), "stop");
    }
}
