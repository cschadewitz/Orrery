//! Agent-designed UI: the limits and text rules of view spec v1, from
//! packages/protocol/src/agent-ui-limits.ts (#1965, ADR 0016).
//!
//! A view spec is untrusted input, whoever wrote it. Everything here is a bound the validator
//! ([`crate::validate_ui_spec`]) enforces before a spec is stored and again before it is read: how
//! large a spec may be, how many of each thing it may hold, and which characters a string in it may
//! contain.

use orrery_js::regexp::RegExp;
use orrery_js::{json, string};
use serde_json::Value;

pub use crate::generated::agent_ui_limits::*;

/// Characters no string in a spec may hold: controls (a tab and a line break included), format
/// characters (bidi overrides and isolates, zero-width spaces and joiners, the soft hyphen, tag
/// characters), private-use code points (a bundled symbol face could give one a glyph), lone
/// surrogates, the line and paragraph separators, and every other default-ignorable code point
/// (variation selectors, Hangul fillers), which draw nothing and can carry hidden text.
fn forbidden_character() -> &'static RegExp {
    orrery_js::regexp!(
        r"[\p{Cc}\p{Cf}\p{Co}\p{Cs}\p{Zl}\p{Zp}\p{Default_Ignorable_Code_Point}]",
        "gu"
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiTextProblem {
    ForbiddenCharacter,
    NotNfc,
    Untrimmed,
    TooManyLines,
}

impl UiTextProblem {
    /// What a schema says about a text with this problem.
    pub fn message(self) -> &'static str {
        match self {
            Self::ForbiddenCharacter => {
                "holds a control, bidi, zero-width, private-use or other invisible character; use plain visible text"
            }
            Self::NotNfc => "is not in Unicode NFC; normalize it",
            Self::Untrimmed => "starts or ends with white space",
            Self::TooManyLines => {
                const { assert!(UI_LIMITS.note_lines == 8) };
                "has more than 8 lines"
            }
        }
    }
}

/// What is wrong with a spec string, or `None`. `multiline` is a note: it may break lines with `\n`
/// (never `\r` or a tab), up to `UI_LIMITS.note_lines`.
pub fn ui_text_problem(text: &str, multiline: bool) -> Option<UiTextProblem> {
    let lines: Vec<&str> = if multiline {
        text.split('\n').collect()
    } else {
        vec![text]
    };
    if lines.iter().any(|line| forbidden_character().test(line)) {
        return Some(UiTextProblem::ForbiddenCharacter);
    }
    if string::nfc(text) != text {
        return Some(UiTextProblem::NotNfc);
    }
    if string::trim(text) != text {
        return Some(UiTextProblem::Untrimmed);
    }
    if lines.len() > UI_LIMITS.note_lines as usize {
        return Some(UiTextProblem::TooManyLines);
    }
    None
}

/// Text from outside a spec (a run's name, a gate's question) made safe to draw as one inert line:
/// NFC, invisible and control characters replaced by a space, white space collapsed, cut to
/// `UI_DATA_LIMITS.cell_chars` UTF-16 units on a code point boundary with an ellipsis. A data
/// resolver passes every text and machine cell through it.
pub fn ui_inert_text(text: &str) -> String {
    ui_inert_text_within(text, UI_DATA_LIMITS.cell_chars as usize)
}

/// [`ui_inert_text`], cut to `max` UTF-16 units instead.
pub fn ui_inert_text_within(text: &str, max: usize) -> String {
    let visible = forbidden_character().replace(&string::nfc(text), " ");
    let plain = orrery_js::regexp!(r"\s+", "gu").replace(&visible, " ");
    let plain = string::trim(&plain);
    if string::len(plain) <= max {
        return plain.to_owned();
    }
    let mut cut = String::new();
    let mut units = 0;
    for point in plain.chars() {
        // Nothing here stands for a lone surrogate any more, so a character is one or two units.
        if units + point.len_utf16() + 1 > max {
            break;
        }
        units += point.len_utf16();
        cut.push(point);
    }
    format!("{}…", string::trim_end(&cut))
}

impl UiWindow {
    /// A window's length in milliseconds, `UI_WINDOW_MS`. The daemon resolves a window against its
    /// own clock when the binding is queried.
    pub const fn ms(self) -> i64 {
        match self {
            Self::PT1H => 3_600_000,
            Self::P1D => 86_400_000,
            Self::P7D => 7 * 86_400_000,
            Self::P30D => 30 * 86_400_000,
        }
    }
}

/// How a window of a count over time is cut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiTimeBuckets {
    pub bucket_ms: i64,
    pub buckets: i64,
}

impl UiTimeWindow {
    /// The bucket the window is cut into, `UI_TIME_BUCKETS`: a day is counted by the hour, a week
    /// and thirty days by the day.
    pub const fn buckets(self) -> UiTimeBuckets {
        let (bucket_ms, buckets) = match self {
            Self::P1D => (3_600_000, 24),
            Self::P7D => (86_400_000, 7),
            Self::P30D => (86_400_000, 30),
        };
        UiTimeBuckets { bucket_ms, buckets }
    }
}

/// `value` as canonical JSON: object keys sorted, no white space. What a spec's size is measured on
/// and what its digest is taken over, so two spellings of one spec are one spec.
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        Value::Object(fields) => {
            let mut fields: Vec<(&String, &Value)> = fields.iter().collect();
            fields.sort_by(|(a, _), (b, _)| string::compare(a, b));
            out.push('{');
            for (index, (key, item)) in fields.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&json::quote(key));
                out.push(':');
                write_canonical(item, out);
            }
            out.push('}');
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => out.push_str(&json::stringify(value)),
    }
}
