//! Reading what the SDK sent, which is checked field by field and never trusted to have a shape.

use serde_json::Value;

/// A number as JavaScript has it. JSON holds no `NaN` and no infinity, so it is always finite.
pub(crate) fn number_of(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64)
}

pub(crate) fn text_of(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str)
}

/// The items of a list, or none for anything else.
pub(crate) fn items_of(value: Option<&Value>) -> &[Value] {
    value.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// A count: a whole number that is not below zero.
pub(crate) fn count_of(value: Option<&Value>) -> Option<f64> {
    number_of(value).filter(|n| *n >= 0.0).map(f64::floor)
}
