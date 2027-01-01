//! Reading what Codex sends. It is checked field by field, as the TypeScript does: a strict type
//! would refuse messages the TypeScript accepts.

use serde_json::Value;

pub(crate) use orrery_js::json::{quote, stringify, to_value as to_json};

/// `JSON.parse`, or `None` when it throws. A number too large for a double is refused with the whole
/// line: read as `null` it would mean "no next page" or "no account", where the TypeScript's checks
/// refuse its `Infinity`.
pub(crate) fn parse(text: &str) -> Option<Value> {
    orrery_js::json::parse_finite(text).ok()
}

/// `Number.isSafeInteger(value)`, and the integer.
pub(crate) fn safe_integer(value: Option<&Value>) -> Option<i64> {
    const MAX: f64 = 9_007_199_254_740_991.0;
    let number = value?.as_f64()?;
    #[allow(clippy::cast_possible_truncation)] // within 2^53, checked
    (number.fract() == 0.0 && number.abs() <= MAX).then_some(number as i64)
}

/// `Number.isInteger(value)`.
pub(crate) fn is_integer(value: &Value) -> bool {
    value.as_f64().is_some_and(|n| n.is_finite() && n.fract() == 0.0)
}

/// `value[name]` when `value` is an object and the field a string.
pub(crate) fn text<'a>(value: &'a Value, name: &str) -> Option<&'a str> {
    value.get(name)?.as_str()
}

/// A field that may be a string, `null` or missing: `None` when it is anything else.
#[allow(clippy::option_option)] // malformed, absent, present
pub(crate) fn nullable_string(value: Option<&Value>) -> Option<Option<&str>> {
    match value {
        None | Some(Value::Null) => Some(None),
        Some(Value::String(text)) => Some(Some(text)),
        Some(_) => None,
    }
}

/// `fields` without those that are `null`: the TypeScript leaves out what it does not know.
pub(crate) fn known(mut fields: Value) -> Value {
    if let Value::Object(fields) = &mut fields {
        fields.retain(|_, value| !value.is_null());
    }
    fields
}
