//! JavaScript semantics the wire and the store depend on: JSON text, numbers, string length, dates, regular expressions, collation.
//!
//! Piece: SCHEMA. See rust/PORTING.md.
//!
//! | JavaScript | Here |
//! | --- | --- |
//! | `JSON.parse`, `JSON.stringify` | [`json::parse`], [`json::stringify`], [`json::stringify_indent`] |
//! | `s.length`, `slice`, `indexOf`, `trim`, `<`, `localeCompare` | [`string`] |
//! | `String(n)`, `Number(s)`, `toFixed`, `Math.round` | [`number`] |
//! | `new RegExp(p, f)`, `test`, `exec`, `replace` | [`regexp::RegExp`], [`regexp!`] |
//! | `Date.parse`, `toISOString` | [`date`] |
//! | `URL.canParse`, `encodeURIComponent` | [`uri`] |
//! | `Buffer.from(s, "base64")`, `TextDecoder` | [`buffer`] |
//!
//! # Lone surrogates
//!
//! A JavaScript string can hold half of a surrogate pair, most often because `slice` cut an emoji in
//! two. JSON carries it as `\ud83d`, so logs and requests contain it. A Rust `String` cannot, so this
//! crate stands the surrogate `U+D800 + n` in for the private code point `U+10F800 + n`. Every function
//! here knows this: [`json`] reads and writes the escape, [`string::len`] counts one unit. Text that
//! leaves as UTF-8 by another way (a file that is not JSON, a pipe, a hash) goes through
//! [`string::to_utf8`], which writes U+FFFD as `Buffer.from` does.

pub mod buffer;
pub mod date;
pub mod json;
pub mod number;
pub mod regexp;
pub mod string;
pub mod uri;

/// JavaScript's `SyntaxError`, with V8's message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxError {
    pub message: String,
}

impl SyntaxError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SyntaxError {}

/// Fields whose TypeScript type is `T | null | undefined`: `None` is left out, `Some(None)` is `null`.
///
/// Use as `#[serde(default, with = "orrery_js::double_option", skip_serializing_if = "Option::is_none")]`.
pub mod double_option {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<T: Serialize, S: Serializer>(value: &Option<Option<T>>, serializer: S) -> Result<S::Ok, S::Error> {
        match value {
            None | Some(None) => serializer.serialize_none(),
            Some(Some(value)) => value.serialize(serializer),
        }
    }

    pub fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Option<T>>, D::Error> {
        Option::<T>::deserialize(deserializer).map(Some)
    }
}
