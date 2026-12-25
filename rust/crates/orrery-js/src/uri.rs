//! URLs and percent-encoding.

pub use url::Url;

/// `URL.canParse(text)`.
pub fn can_parse(text: &str) -> bool {
    Url::parse(text).is_ok()
}

fn encode(text: &str, keep: &[u8]) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in crate::string::to_utf8(text).bytes() {
        if byte.is_ascii_alphanumeric() || keep.contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `encodeURIComponent(text)`. JavaScript throws on a lone surrogate; this writes U+FFFD's bytes.
pub fn encode_component(text: &str) -> String {
    encode(text, b"-_.!~*'()")
}

/// `encodeURI(text)`.
pub fn encode_uri(text: &str) -> String {
    encode(text, b"-_.!~*'();/?:@&=+$,#")
}

/// `decodeURIComponent(text)`; `None` where JavaScript throws `URIError: URI malformed`.
pub fn decode_component(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let digit = |offset: usize| bytes.get(at + offset).and_then(|digit| (*digit as char).to_digit(16));
            out.push((digit(1)? * 16 + digit(2)?) as u8);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(out).ok()
}
