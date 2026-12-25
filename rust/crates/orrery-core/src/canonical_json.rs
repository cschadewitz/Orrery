//! `canonicalJson`, from packages/engine/src/admission-retry.ts: the text two commands, workflow
//! definitions or records are compared and hashed by.

use orrery_base::{ErrorCode, Json, OrreryError, Result};
use orrery_js::{json, string};

const MAX_BYTES: usize = 256 * 1024;
const MAX_DEPTH: usize = 32;

/// Exact JSON comparison: no coercion, Unicode rewriting, moving defaults or array sorting.
/// `Err` past 256 KiB or 32 levels.
pub fn canonical_json(value: &Json) -> Result<String> {
    let mut writer = Writer {
        text: String::new(),
        bytes: 0,
        bounded: true,
    };
    writer.visit(value, 0)?;
    Ok(writer.text)
}

/// `canonicalJson(value, false)`: the same text, of any size.
pub fn canonical_json_unbounded(value: &Json) -> String {
    let mut writer = Writer {
        text: String::new(),
        bytes: 0,
        bounded: false,
    };
    // Only the bounds make it fail.
    let _ = writer.visit(value, 0);
    writer.text
}

struct Writer {
    text: String,
    bytes: usize,
    bounded: bool,
}

fn refused(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::WorkflowInputInvalid, message)
}

impl Writer {
    fn push(&mut self, text: &str) -> Result<()> {
        self.text.push_str(text);
        self.count(text.len())
    }

    fn count(&mut self, bytes: usize) -> Result<()> {
        self.bytes += bytes;
        if self.bounded && self.bytes > MAX_BYTES {
            return Err(refused("Retry command exceeds 256 KiB"));
        }
        Ok(())
    }

    fn visit(&mut self, value: &Json, depth: usize) -> Result<()> {
        if self.bounded && depth > MAX_DEPTH {
            return Err(refused("Retry command exceeds depth 32"));
        }
        match value {
            Json::Null | Json::Bool(_) | Json::Number(_) | Json::String(_) => self.push(&json::stringify(value)),
            Json::Array(items) => {
                self.push("[")?;
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        self.push(",")?;
                    }
                    self.visit(item, depth + 1)?;
                }
                self.push("]")
            }
            Json::Object(fields) => {
                let mut keys: Vec<&String> = fields.keys().collect();
                keys.sort_by(|a, b| string::compare(a, b));
                self.push("{")?;
                for (index, key) in keys.into_iter().enumerate() {
                    if index > 0 {
                        self.push(",")?;
                    }
                    self.push(&json::quote(key))?;
                    self.push(":")?;
                    self.visit(&fields[key], depth + 1)?;
                }
                self.push("}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orrery_base::json;

    #[test]
    fn sorts_keys_by_utf16_and_keeps_everything_else() {
        let value = json!({ "b": [2, 1.5, null], "a": { "z": true, "y": "\u{1F600}" }, "\u{FFFD}": 1, "\u{1F600}": 2 });
        assert_eq!(
            canonical_json(&value).unwrap(),
            "{\"a\":{\"y\":\"\u{1F600}\",\"z\":true},\"b\":[2,1.5,null],\"\u{1F600}\":2,\"\u{FFFD}\":1}"
        );
        assert_eq!(
            canonical_json(&json!({ "10": 1, "9": 2 })).unwrap(),
            r#"{"10":1,"9":2}"#
        );
    }

    #[test]
    fn bounds_depth_and_size_only_when_asked() {
        let nested = |levels: usize| (0..levels).fold(json!(0), |inner, _| json!([inner]));
        assert!(canonical_json(&nested(32)).is_ok());
        let error = canonical_json(&nested(33)).unwrap_err();
        assert!(error.is(ErrorCode::WorkflowInputInvalid));
        assert_eq!(error.message(), "Retry command exceeds depth 32");
        assert_eq!(canonical_json_unbounded(&nested(33)).len(), 67);

        // The quotes count: 256 KiB exactly passes, one byte more does not.
        assert!(canonical_json(&json!("x".repeat(MAX_BYTES - 2))).is_ok());
        let error = canonical_json(&json!("x".repeat(MAX_BYTES - 1))).unwrap_err();
        assert_eq!(error.message(), "Retry command exceeds 256 KiB");
        assert_eq!(
            canonical_json_unbounded(&json!("x".repeat(MAX_BYTES))).len(),
            MAX_BYTES + 2
        );
    }
}
