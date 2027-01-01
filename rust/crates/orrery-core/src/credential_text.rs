//! The common standalone credential formats Orrery recognizes in text, for redaction (not secret discovery).

use std::ops::Range;

/// How each part of a JWT but the last begins.
const JWT_START: &[u8] = b"eyJ";

/// Where `text` holds a recognizable credential, in bytes, in order and without overlap. A JWT
/// (`eyJ….eyJ….…`) is followed by hand, each part measured once: as one expression, every
/// `eyJ` inside a long part would read that part again, and a text of nothing else would hold
/// the process for seconds.
pub fn credential_spans(text: &str) -> Vec<Range<usize>> {
    let text = text.as_bytes();
    let part_end = |from: usize| from + run(&text[from..], in_a_part);
    let mut spans = Vec::new();
    // The first part last measured, and where a JWT whose first part it is would end.
    let mut measured = 0;
    let mut jwt_end = None;
    let mut at = 0;
    while at < text.len() {
        let start = at;
        if let Some(length) = key_length(&text[start..]) {
            at += length;
            spans.push(start..at);
            continue;
        }
        if !text[start..].starts_with(JWT_START) {
            at += 1;
            continue;
        }
        let content = start + JWT_START.len();
        at = content;
        if content > measured {
            measured = part_end(content);
            jwt_end = None;
            let second = measured + 1;
            if text.get(measured) == Some(&b'.') && text[second..].starts_with(JWT_START) {
                let second_end = part_end(second);
                let third = second_end + 1;
                if second_end > second + JWT_START.len() && text.get(second_end) == Some(&b'.') {
                    jwt_end = Some(part_end(third)).filter(|end| *end > third);
                }
            }
        }
        let Some(end) = jwt_end.filter(|_| content < measured) else {
            continue;
        };
        spans.push(start..end);
        at = end;
    }
    spans
}

/// `text` with every recognizable credential replaced by `[REDACTED]`.
pub fn redact_credentials(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for span in credential_spans(text) {
        out.push_str(&text[from..span.start]);
        out.push_str("[REDACTED]");
        from = span.end;
    }
    out.push_str(&text[from..]);
    out
}

/// `[A-Za-z0-9_-]`
fn in_a_part(byte: u8) -> bool {
    in_a_word(byte) || byte == b'-'
}

/// `[A-Za-z0-9_]`
fn in_a_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// `[A-Za-z0-9-]`
fn in_a_name(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-'
}

/// How many bytes at the start of `text` belong together.
fn run(text: &[u8], belongs: fn(u8) -> bool) -> usize {
    text.iter().take_while(|byte| belongs(**byte)).count()
}

/// How long the provider's key is that `text` begins with:
/// `sk-(?:proj-)?[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9_]{16,}|github_pat_[A-Za-z0-9_]{16,}|xox[baprs]-[A-Za-z0-9-]{10,}`.
fn key_length(text: &[u8]) -> Option<usize> {
    let (prefix, least, belongs): (usize, usize, fn(u8) -> bool) = match text {
        // What follows may be `proj-`, which is as good as any other five letters of a key.
        [b's', b'k', b'-', ..] => (3, 16, in_a_part),
        [b'g', b'h', b'p' | b'o' | b'u' | b's' | b'r', b'_', ..] => (4, 16, in_a_word),
        [b'x', b'o', b'x', b'b' | b'a' | b'p' | b'r' | b's', b'-', ..] => (5, 10, in_a_name),
        _ if text.starts_with(b"github_pat_") => (11, 16, in_a_word),
        _ => return None,
    };
    let length = run(&text[prefix..], belongs);
    (length >= least).then_some(prefix + length)
}
