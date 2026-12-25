//! Reading a value in the body of a function that a schema calls.
//!
//! A body mostly sees a value its schema accepted, so a field of another type here is only one that a test
//! gives. Such a field reads as an empty text or list, and nothing panics.

use std::collections::HashSet;

use orrery_js::json::{Error, Exotic, Map, Value, from_value, stringify};
use serde::de::DeserializeOwned;

/// `value[key]`, or `None` when that is `undefined`.
pub fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object()?.get(key).filter(|value| !is_undefined(value))
}

/// `value[key] !== undefined`
pub fn has(value: &Value, key: &str) -> bool {
    field(value, key).is_some()
}

pub fn is_undefined(value: &Value) -> bool {
    Exotic::of(value) == Some(Exotic::Undefined)
}

pub fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    field(value, key).and_then(Value::as_str).unwrap_or_default()
}

/// The number at `key`; `NaN` when there is none, as JavaScript reads it, so that no comparison holds.
pub fn number(value: &Value, key: &str) -> f64 {
    field(value, key).and_then(Value::as_f64).unwrap_or(f64::NAN)
}

pub fn is_true(value: &Value, key: &str) -> bool {
    field(value, key) == Some(&Value::Bool(true))
}

pub fn items<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    field(value, key).map_or(&[], list)
}

pub fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

/// `Object.entries(value[key] ?? {})`
pub fn entries<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = (&'a String, &'a Value)> {
    let map = field(value, key).and_then(Value::as_object);
    map.into_iter().flat_map(Map::iter)
}

/// `Object.keys(value).length`
pub fn key_count(value: &Value) -> usize {
    value.as_object().map_or(0, Map::len)
}

/// `new Set(values).size === values.length`, for texts, numbers and booleans.
pub fn all_differ<'a>(values: impl IntoIterator<Item = &'a Value>) -> bool {
    let mut seen = HashSet::new();
    values.into_iter().all(|value| seen.insert(stringify(value)))
}

/// `Date.parse(value[key])`; `NaN` when it is no time.
pub fn time(value: &Value, key: &str) -> f64 {
    orrery_js::date::parse(text(value, key)).map_or(f64::NAN, |time| time as f64)
}

/// Reads the value of a body into its type.
///
/// An integer that is too large has an issue already, and Zod goes on to the bodies with it. It is read as
/// the nearest one that a type can hold, so the bodies still find what else is wrong.
pub fn read<T: DeserializeOwned>(value: &Value) -> Result<T, Error> {
    fn hold(value: &mut Value) {
        match value {
            Value::Number(number) if !number.is_i64() => {
                let float = number.as_f64().unwrap_or_default();
                if float.fract() == 0.0 {
                    *value = Value::from(float as i64);
                }
            }
            Value::Array(items) => items.iter_mut().for_each(hold),
            Value::Object(fields) => fields.values_mut().for_each(hold),
            _ => {}
        }
    }
    from_value(value.clone()).or_else(|_| {
        let mut value = value.clone();
        hold(&mut value);
        from_value(value)
    })
}

/// `!!value[key]`
pub fn is_truthy(value: &Value, key: &str) -> bool {
    match field(value, key) {
        None | Some(Value::Null | Value::Bool(false)) => false,
        Some(Value::Number(number)) => number.as_f64() != Some(0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}
