//! Reading what Codex sends. It is checked field by field, as the TypeScript does: a strict type
//! would refuse messages the TypeScript accepts.

use serde::Serialize;
use serde_json::Value;

/// `JSON.parse`, or `None` when it throws.
// TODO(CODEX): orrery_js::json::parse, once SCHEMA has it.
#[allow(clippy::disallowed_methods)]
pub(crate) fn parse(text: &str) -> Option<Value> {
    serde_json::from_str(text).ok()
}

/// `JSON.stringify`.
// TODO(CODEX): orrery_js::json::stringify, once SCHEMA has it.
pub(crate) fn stringify(value: &Value) -> String {
    value.to_string()
}

/// `JSON.stringify` of a string: how messages quote what someone else wrote.
pub(crate) fn quote(text: &str) -> String {
    stringify(&Value::from(text))
}

/// A message of the generated protocol as JSON. None of them can fail to serialize.
pub(crate) fn to_json(message: &impl Serialize) -> Value {
    serde_json::to_value(message).unwrap_or(Value::Null)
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
