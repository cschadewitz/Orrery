//! A run's protected values in a file's bytes (#2534): taken out of text, looked for in the rest.
//!
//! Text gets the redaction every other read gives (`redact_execution_value`), over its UTF-8 bytes: a
//! place where a value's bytes stand in valid UTF-8 is a place where its characters do. The TypeScript
//! goes over it a segment at a time, to let everything else have a turn; here the caller is on a
//! thread of its own, and one pass gives the same.
//!
//! A file that is not text cannot have a value taken out of it, so it is only searched, for each
//! value's UTF-8 bytes. A value that is compressed, encrypted, in another text encoding or written
//! as base64 or hexadecimal is not found. A very short value is found by chance in almost any file.

use orrery_js::string::to_utf8;
use orrery_store::{ProtectedPattern, protected_pattern};

const REDACTED: &[u8] = b"[REDACTED]";

#[derive(Debug, PartialEq)]
pub enum Redacted {
    /// The text holds none of the values.
    Unchanged,
    Changed(Vec<u8>),
    /// The result would be past the limit.
    TooLarge,
}

/// `text`, which is valid UTF-8, with every value in `needles` replaced. `needles` is longest first, as
/// `protected_needles` gives them, and none may be empty.
pub fn redact_text_bytes(text: &[u8], needles: &[String], max_bytes: usize) -> Redacted {
    let pattern = match protected_pattern(needles) {
        ProtectedPattern::None => return Redacted::Unchanged,
        ProtectedPattern::Some(pattern) => pattern,
        // Nothing of the text may be shown, as `redact_execution_value` shows nothing of it.
        ProtectedPattern::TooMany => return Redacted::Changed(REDACTED.to_vec()),
    };
    let mut out = Vec::new();
    let mut end = 0;
    let mut push = |piece: &[u8]| {
        out.extend_from_slice(piece);
        out.len() <= max_bytes
    };
    for found in pattern.find_iter(text) {
        if !push(&text[end..found.start()]) || !push(REDACTED) {
            return Redacted::TooLarge;
        }
        end = found.end();
    }
    if end == 0 && text.len() <= max_bytes {
        // No value is empty, so nothing was found.
        return Redacted::Unchanged;
    }
    if push(&text[end..]) {
        Redacted::Changed(out)
    } else {
        Redacted::TooLarge
    }
}

/// Whether `bytes` holds the UTF-8 bytes of any of `needles`.
pub fn holds_protected(bytes: &[u8], needles: &[String]) -> bool {
    let needles: Vec<_> = needles.iter().map(|needle| to_utf8(needle)).collect();
    let needles: Vec<&[u8]> = needles.iter().map(|needle| needle.as_bytes()).collect();
    match protected_pattern(&needles) {
        ProtectedPattern::None => false,
        ProtectedPattern::Some(pattern) => pattern.is_match(bytes),
        ProtectedPattern::TooMany => true,
    }
}
