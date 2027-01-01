//! `Buffer` and `TextDecoder`.

use crate::string;
use base64::Engine;
use base64::alphabet;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig, STANDARD, URL_SAFE_NO_PAD};
use std::borrow::Cow;

/// `buffer.toString("base64")`.
pub fn to_base64(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

/// `buffer.toString("base64url")`.
pub fn to_base64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// The text as Node's decoders read it: the low byte of each UTF-16 unit, so that `字` (U+5B57) is a `W`.
fn low_bytes(text: &str) -> Cow<'_, [u8]> {
    if text.is_ascii() {
        return Cow::Borrowed(text.as_bytes());
    }
    string::units(text)
        .into_iter()
        .map(|unit| unit.to_le_bytes()[0])
        .collect()
}

/// `Buffer.from(text, "base64")`, which also reads `base64url` and never fails: it skips what is not
/// in either alphabet and stops at the first `=`.
pub fn from_base64(text: &str) -> Vec<u8> {
    const LENIENT: GeneralPurpose = GeneralPurpose::new(
        &alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_allow_trailing_bits(true)
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent),
    );
    let mut clean: Vec<u8> = low_bytes(text)
        .iter()
        .copied()
        .take_while(|byte| *byte != b'=')
        .filter_map(|byte| match byte {
            b'-' => Some(b'+'),
            b'_' => Some(b'/'),
            b'+' | b'/' => Some(byte),
            _ => byte.is_ascii_alphanumeric().then_some(byte),
        })
        .collect();
    // One character left over holds no whole byte.
    if clean.len() % 4 == 1 {
        clean.pop();
    }
    LENIENT.decode(clean).unwrap_or_default()
}

/// `buffer.toString("hex")`.
pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `Buffer.from(text, "hex")`: stops at the first pair that is not hexadecimal.
pub fn from_hex(text: &str) -> Vec<u8> {
    low_bytes(text)
        .as_chunks::<2>()
        .0
        .iter()
        .map_while(|pair| Some(((pair[0] as char).to_digit(16)? * 16 + (pair[1] as char).to_digit(16)?) as u8))
        .collect()
}

/// `buffer.toString("utf8")`: each bad sequence becomes U+FFFD. A byte order mark stays.
pub fn to_utf8(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// `new TextDecoder("utf-8", { fatal: true }).decode(bytes)`: `None` where it throws. Drops a leading
/// byte order mark.
pub fn decode_utf8_fatal(bytes: &[u8]) -> Option<String> {
    String::from_utf8(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes).to_vec()).ok()
}

/// `new TextDecoder().decode(bytes)`.
pub fn decode_utf8(bytes: &[u8]) -> String {
    to_utf8(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))
}
