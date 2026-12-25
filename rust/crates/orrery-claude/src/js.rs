//! Reading what the SDK sent, which is checked field by field and never trusted to have a shape.

use orrery_js::string;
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

/// CLI text cleaned for showing to people: control and direction characters out, cut to `max`.
pub(crate) fn label(value: Option<&Value>, max: usize) -> Option<String> {
    let clean: String = text_of(value)?
        .chars()
        .map(|c| match c {
            '\u{0}'..='\u{1f}'
            | '\u{7f}'..='\u{9f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => ' ',
            c => c,
        })
        .collect();
    let clean = string::trim(&clean);
    if clean.is_empty() {
        return None;
    }
    if string::len(clean) <= max {
        return Some(clean.to_owned());
    }
    let end = isize::try_from(max).unwrap_or(isize::MAX) - 1;
    Some(format!("{}\u{2026}", string::slice(clean, 0, Some(end))))
}
