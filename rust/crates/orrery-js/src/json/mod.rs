//! `JSON.parse` and `JSON.stringify`, byte for byte.
//!
//! A value is a [`serde_json::Value`] whose object is a JavaScript object: keys keep the order they
//! were first written in, except that keys that are array indexes come first, in ascending order.
//! There is one number type, so a whole number is always stored as an integer: `1.0` and `1` are equal.

mod exotic;
mod parse;
mod write;

use serde::Serialize;
use serde::de::DeserializeOwned;
pub use serde_json::{Error, Map, Number, Value, json};

pub use crate::SyntaxError;
pub use exotic::Exotic;
pub use parse::MAX_DEPTH;

/// `JSON.parse(text)`, with V8's error messages.
///
/// Two differences, both on input no caller sends: nesting past [`MAX_DEPTH`] is a syntax error, and
/// a number too large for a double reads as `null` (JavaScript reads `Infinity`, which it writes
/// back as `null`). Where a check tells the two apart, use [`parse_finite`].
pub fn parse(text: &str) -> Result<Value, SyntaxError> {
    parse::parse(text).map(|(value, _)| value)
}

/// [`parse`] for a peer whose `null` means "there is none": a number too large for a double, which
/// JavaScript's checks refuse as `Infinity`, is a syntax error rather than that `null`.
pub fn parse_finite(text: &str) -> Result<Value, SyntaxError> {
    match parse::parse(text)? {
        (value, true) => Ok(value),
        (_, false) => Err(SyntaxError::new("Number out of range in JSON")),
    }
}

/// `JSON.parse(buffer.toString("utf8"))`.
pub fn parse_slice(bytes: &[u8]) -> Result<Value, SyntaxError> {
    parse(&String::from_utf8_lossy(bytes))
}

/// `JSON.stringify(value)`. For a type, an `Option` that must be left out needs `skip_serializing_if`.
///
/// # Panics
/// When the type's own `Serialize` fails, or it has a map whose keys are not strings. Neither
/// depends on data.
pub fn stringify<T: Serialize + ?Sized>(value: &T) -> String {
    write::write(value, "")
}

/// `JSON.stringify(value, null, indent)`.
pub fn stringify_indent<T: Serialize + ?Sized>(value: &T, indent: usize) -> String {
    write::write(value, &" ".repeat(indent.min(10)))
}

/// `JSON.stringify(value, null, indent)`, where `indent` is text: at most its first ten characters.
pub fn stringify_indent_with<T: Serialize + ?Sized>(value: &T, indent: &str) -> String {
    write::write(value, &crate::string::slice(indent, 0, Some(10)))
}

/// A string as `JSON.stringify` writes it, quotes included.
pub fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    write::string(&mut out, text);
    out
}

/// The value `JSON.parse(JSON.stringify(value))` gives.
///
/// # Panics
/// As [`stringify`].
pub fn to_value<T: Serialize + ?Sized>(value: &T) -> Value {
    let mut value = match serde_json::to_value(value) {
        Ok(value) => value,
        Err(error) => panic!("a type could not be written as JSON: {error}"),
    };
    normalize(&mut value);
    value
}

/// Reads a type out of a value. This does not validate: parse with the type's schema first.
pub fn from_value<T: DeserializeOwned>(value: Value) -> Result<T, Error> {
    serde_json::from_value(value)
}

/// A JavaScript number as a JSON number. `NaN` and the infinities are `null`, as `JSON.stringify` has it.
pub fn number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() <= crate::number::MAX_SAFE_INTEGER as f64 {
        Value::from(value as i64)
    } else {
        Number::from_f64(value).map_or(Value::Null, Value::Number)
    }
}

/// Puts a value built by hand into the form [`parse`] gives: whole numbers as integers, array-index
/// keys first.
pub fn normalize(value: &mut Value) {
    match value {
        Value::Number(n) => {
            if n.is_f64()
                && let Some(f) = n.as_f64()
            {
                *value = number(f);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(normalize),
        Value::Object(map) => {
            order_index_keys(map);
            map.values_mut().for_each(normalize);
        }
        _ => {}
    }
}

/// The array index a property name stands for, if it is one: `"0"`, `"17"`, not `"01"` or `"-1"`.
pub fn array_index(key: &str) -> Option<u32> {
    let bytes = key.as_bytes();
    if bytes.is_empty() || bytes.len() > 10 || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    if bytes[0] == b'0' && bytes.len() > 1 {
        return None;
    }
    // 2^32 - 1 is not an array index, but V8 orders by integer index, which reaches past it only for typed arrays.
    key.parse::<u32>().ok().filter(|n| *n != u32::MAX)
}

/// Puts array-index keys first, in order, as a JavaScript object has them.
pub fn order_index_keys(map: &mut Map<String, Value>) {
    if !map.keys().any(|key| array_index(key).is_some()) {
        return;
    }
    let mut indexed: Vec<(u32, String, Value)> = Vec::new();
    let mut named: Vec<(String, Value)> = Vec::new();
    for (key, value) in std::mem::take(map) {
        match array_index(&key) {
            Some(index) => indexed.push((index, key, value)),
            None => named.push((key, value)),
        }
    }
    indexed.sort_by_key(|(index, _, _)| *index);
    map.extend(indexed.into_iter().map(|(_, key, value)| (key, value)));
    map.extend(named);
}

#[cfg(test)]
mod tests;
