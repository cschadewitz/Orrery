//! From packages/protocol/src/revision-input.ts.

use orrery_js::string::byte_len;
use serde_json::Value;

/// At most 32 deep and `bytes` long as JSON.
fn bounded(value: &Value, bytes: usize) -> bool {
    fn shallow(value: &Value, depth: usize) -> bool {
        depth <= 32
            && match value {
                Value::Array(items) => items.iter().all(|item| shallow(item, depth + 1)),
                Value::Object(fields) => fields.values().all(|item| shallow(item, depth + 1)),
                _ => true,
            }
    }
    shallow(value, 0) && orrery_js::json::stringify(value).len() <= bytes
}

pub fn is_revision_text(text: &Value) -> bool {
    text.as_str().is_some_and(|text| byte_len(text) <= 65536)
}

pub fn are_revision_values(values: &Value) -> bool {
    bounded(values, 65536)
}

pub fn is_revision_key(key: &Value) -> bool {
    key.as_str().is_some_and(|key| byte_len(key) <= 128)
}

pub fn is_revision_request(params: &Value) -> bool {
    bounded(params, 262_144)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn nested(depth: usize) -> Value {
        (0..depth).fold(json!(1), |inner, _| json!([inner]))
    }

    #[test]
    fn values_are_bounded_in_depth_and_bytes() {
        assert!(are_revision_values(&nested(32)));
        assert!(!are_revision_values(&nested(33)));
        // `{"a":""}` is 8 bytes.
        assert!(are_revision_values(&json!({ "a": "é".repeat(32764) })));
        assert!(!are_revision_values(&json!({ "a": "é".repeat(32765) })));
    }

    #[test]
    fn a_text_is_counted_in_bytes() {
        assert!(is_revision_text(&json!("é".repeat(32768))));
        assert!(!is_revision_text(&json!("é".repeat(32769))));
        assert!(!is_revision_key(&json!("a".repeat(129))));
    }
}
