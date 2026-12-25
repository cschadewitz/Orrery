//! From packages/protocol/src/admission-retry.ts.

use orrery_js::string::byte_len;
use serde_json::Value;

/// Between 1 and 128 UTF-8 bytes.
pub fn is_retry_key(key: &Value) -> bool {
    key.as_str().is_some_and(|key| (1..=128).contains(&byte_len(key)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_retry_key_is_counted_in_bytes() {
        let key = |text: String| is_retry_key(&Value::String(text));
        assert!(!key(String::new()));
        assert!(key("a".repeat(128)));
        assert!(!key("a".repeat(129)));
        assert!(key("é".repeat(64)));
        assert!(!key("é".repeat(65)));
    }
}
