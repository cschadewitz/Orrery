//! The two calls of the `yaml` package this crate needs.

use orrery_base::OrreryError;
use serde_json::Value;

use crate::expr::JsValue;

/// `parse(text)`.
pub(crate) fn parse(text: &str) -> Result<Value, OrreryError> {
    let _ = text;
    todo!("CORE: orrery-yaml")
}

/// `stringify(value).trimEnd()`.
pub(crate) fn stringify(value: &Value) -> String {
    let _ = value;
    todo!("CORE: orrery-yaml")
}

/// [`stringify`] as templates show an object or an array: `undefined` is left out of an object and
/// is `null` in an array.
pub(crate) fn stringify_value(value: &JsValue) -> String {
    stringify(&value.to_json().unwrap_or(Value::Null))
}
