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
                        self.text.push(',');
                    }
                    self.visit(item, depth + 1)?;
                }
                self.push("]")?;
                self.count(items.len().saturating_sub(1))
            }
            Json::Object(fields) => {
                let mut keys: Vec<&String> = fields.keys().collect();
                keys.sort_by(|a, b| string::compare(a, b));
                self.push("{")?;
                for (index, key) in keys.into_iter().enumerate() {
                    if index > 0 {
                        self.text.push(',');
                    }
                    self.push(&(json::quote(key) + ":"))?;
                    self.visit(&fields[key], depth + 1)?;
                }
                self.push("}")?;
                self.count(fields.len().saturating_sub(1))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use orrery_base::json;
    use orrery_vectors::Answer;

    use super::*;

    #[test]
    fn writes_what_typescript_writes_within_its_bounds() {
        orrery_vectors::load("admission/canonical_json.bounded").check(|case| {
            let input: Json = case.input();
            match canonical_json(&input) {
                Ok(text) => {
                    assert_eq!(canonical_json_unbounded(&input), text);
                    Answer::json(&text)
                }
                Err(error) => Answer::error(Some(error.code().as_str()), error.message(), None),
            }
        });
    }

    /// Checked against TypeScript once; too large to keep as vectors.
    #[test]
    fn refuses_more_than_256_kib_commas_included() {
        for (within, past) in [
            (json!("x".repeat(MAX_BYTES - 2)), json!("x".repeat(MAX_BYTES - 1))),
            (json!(vec![1; MAX_BYTES / 2 - 1]), json!(vec![1; MAX_BYTES / 2])),
        ] {
            assert!(canonical_json(&within).is_ok());
            let error = canonical_json(&past).unwrap_err();
            assert!(error.is(ErrorCode::WorkflowInputInvalid));
            assert_eq!(error.message(), "Retry command exceeds 256 KiB");
            assert_eq!(canonical_json_unbounded(&past), orrery_js::json::stringify(&past));
        }
    }
}
