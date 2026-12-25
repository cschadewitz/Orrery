//! Read display fields from current or legacy journals without coercing objects to text.

use orrery_js::{json, string};
use serde_json::Value;

const INVALID: &str = "[invalid]";

/// Rendering is deliberately more tolerant than execution schema validation: old logs can omit fields
/// or carry bare gate-option strings. These accessors never change the payload or fill it in.
/// Structured fields are JSON only where the formatter explicitly requests it; invalid display fields
/// reveal no contents.
#[derive(Clone, Copy, Debug)]
pub struct EventPayload<'a>(Option<&'a Value>);

impl<'a> EventPayload<'a> {
    pub fn new(value: &'a Value) -> Self {
        Self(Some(value))
    }

    pub fn field(&self, key: &str) -> Option<&'a Value> {
        self.0?.as_object()?.get(key)
    }

    pub fn record(&self, key: &str) -> EventPayload<'a> {
        EventPayload(self.field(key))
    }

    /// Preserve primitive spellings in old logs, including missing required fields.
    pub fn text(&self, key: &str) -> String {
        match self.field(key) {
            None => "undefined".to_owned(),
            Some(Value::String(text)) => text.clone(),
            Some(value @ (Value::Null | Value::Bool(_) | Value::Number(_))) => json::stringify(value),
            Some(Value::Array(_) | Value::Object(_)) => INVALID.to_owned(),
        }
    }

    /// `text`, cut to `max_length` characters. What a value that cannot be shown reads as is not cut.
    pub fn text_up_to(&self, key: &str, max_length: usize) -> String {
        match self.field(key) {
            Some(Value::Array(_) | Value::Object(_)) => INVALID.to_owned(),
            _ => string::slice(&self.text(key), 0, Some(max_length as isize)),
        }
    }

    pub fn optional_text(&self, key: &str) -> String {
        if truthy(self.field(key)) {
            self.text(key)
        } else {
            String::new()
        }
    }

    pub fn flag(&self, key: &str) -> bool {
        self.field(key) == Some(&Value::Bool(true))
    }

    pub fn list(&self, key: &str) -> &'a [Value] {
        self.field(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
    }

    pub fn strings(&self, key: &str) -> Vec<String> {
        match self.field(key) {
            None => Vec::new(),
            Some(Value::Array(items)) => items
                .iter()
                .map(|item| item.as_str().unwrap_or(INVALID).to_owned())
                .collect(),
            Some(_) => vec![INVALID.to_owned()],
        }
    }

    pub fn option_labels(&self, key: &str) -> Vec<String> {
        self.list(key)
            .iter()
            .map(|option| option_label(option).unwrap_or(INVALID).to_owned())
            .collect()
    }

    pub fn keys(&self) -> Vec<&'a str> {
        self.0
            .and_then(Value::as_object)
            .map(|record| record.keys().map(String::as_str).collect())
            .unwrap_or_default()
    }
}

/// The label of a gate option as `GateOptionSchema` reads one: a bare string is its own label.
fn option_label(option: &Value) -> Option<&str> {
    if let Some(text) = option.as_str() {
        return Some(text);
    }
    let option = option.as_object()?;
    let accepted = option.get("id")?.as_str().is_some_and(|id| !id.is_empty())
        && option.get("consequence").is_none_or(Value::is_string)
        && option.get("destructive").is_none_or(Value::is_boolean);
    option.get("label")?.as_str().filter(|_| accepted)
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|number| number != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}
