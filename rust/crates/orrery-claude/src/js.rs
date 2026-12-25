//! Reading what the SDK sent, which is checked field by field and never trusted to have a shape.

use orrery_js::json;
use serde_json::{Map, Value};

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

/// `String(value)`.
pub(crate) fn js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                item => js_string(Some(item)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
        Some(value) => json::stringify(value),
    }
}

/// The fields of a plain object, or none for a list or anything else.
pub(crate) fn object_of(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(Value::as_object)
}
