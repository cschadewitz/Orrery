//! Replacing secret values Orrery read itself, from packages/core/src/model/secrets.ts.
//!
//! Defense in depth for values Orrery itself read: it does not catch encodings other than the ones
//! below, transformations or fragments of a value.

use std::borrow::Cow;

use orrery_base::{Json, JsonObject};
use orrery_js::string;

/// The secret values to replace, each with the encodings a transport may carry it in, longest first.
#[derive(Clone, Default)]
pub struct SecretNeedles(Vec<String>);

impl SecretNeedles {
    pub fn new<S: AsRef<str>>(secrets: impl IntoIterator<Item = S>) -> Self {
        let mut needles: Vec<String> = Vec::new();
        for secret in secrets {
            for form in encoded_forms(secret.as_ref()) {
                if !needles.contains(&form) {
                    needles.push(form);
                }
            }
        }
        needles.sort_by_key(|needle| std::cmp::Reverse(string::len(needle)));
        SecretNeedles(needles)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// `text` with every occurrence of a value replaced with `[REDACTED]`.
    pub fn text<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let mut out = Cow::Borrowed(text);
        for needle in &self.0 {
            if out.contains(needle.as_str()) {
                out = Cow::Owned(out.replace(needle.as_str(), "[REDACTED]"));
            }
        }
        out
    }

    /// `value` with every string replaced so, object keys included.
    pub fn json(&self, value: &Json) -> Json {
        if self.is_empty() {
            return value.clone();
        }
        match value {
            Json::String(text) => Json::String(self.text(text).into_owned()),
            Json::Array(items) => Json::Array(items.iter().map(|item| self.json(item)).collect()),
            Json::Object(object) => {
                let mut out = JsonObject::new();
                for (key, value) in object {
                    out.insert(self.text(key).into_owned(), self.json(value));
                }
                Json::Object(out)
            }
            other => other.clone(),
        }
    }
}

impl std::fmt::Debug for SecretNeedles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SecretNeedles({})", self.0.len())
    }
}

/// `redactSecretValues(text, secrets)`.
pub fn redact_secret_text<S: AsRef<str>>(text: &str, secrets: impl IntoIterator<Item = S>) -> String {
    SecretNeedles::new(secrets).text(text).into_owned()
}

/// `redactSecretValues(value, secrets)`: replace every occurrence of a resolved secret value in
/// strings, object keys included, with `[REDACTED]`.
pub fn redact_secret_values<S: AsRef<str>>(value: &Json, secrets: impl IntoIterator<Item = S>) -> Json {
    SecretNeedles::new(secrets).json(value)
}

/// A value and the encodings a transport may carry it in: base64 (an SSH host reports what it
/// read that way), unpadded, and base64url. Redacting only the raw value would let an encoded
/// copy through a diagnostic.
fn encoded_forms(value: &str) -> Vec<String> {
    use base64::Engine as _;
    use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE_NO_PAD};
    if value.is_empty() {
        return Vec::new();
    }
    let bytes = string::to_utf8(value);
    let bytes = bytes.as_bytes();
    vec![
        value.to_owned(),
        STANDARD.encode(bytes),
        STANDARD_NO_PAD.encode(bytes),
        URL_SAFE_NO_PAD.encode(bytes),
    ]
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_value_goes_in_every_encoding_and_from_keys_too() {
        let value =
            json!({ "a s3cr?t>": ["s3cr?t>", "czNjcj90Pg==", "czNjcj90Pg", 4, null, { "deep": "x s3cr?t> y" }] });
        assert_eq!(
            redact_secret_values(&value, ["s3cr?t>", ""]),
            json!({ "a [REDACTED]": ["[REDACTED]", "[REDACTED]", "[REDACTED]", 4, null, { "deep": "x [REDACTED] y" }] })
        );
        assert_eq!(redact_secret_text("untouched", Vec::<String>::new()), "untouched");
        assert_eq!(redact_secret_text("ab abc", ["ab", "abc"]), "[REDACTED] [REDACTED]");
    }
}
