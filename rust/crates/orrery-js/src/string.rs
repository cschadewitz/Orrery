//! `String.prototype`, counted in UTF-16 units as JavaScript counts.

use icu_collator::options::CollatorOptions;
use icu_collator::{Collator, CollatorBorrowed};
use icu_locale_core::{Locale, locale};
use std::borrow::Cow;
use std::cmp::Ordering;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

/// Where the 2,048 stand-ins for lone surrogates begin. See the crate's documentation.
pub(crate) const SURROGATE_BASE: u32 = 0x10_f800;

/// The surrogate a character stands in for.
pub(crate) fn as_surrogate(char: char) -> Option<u32> {
    let code = u32::from(char);
    (code >= SURROGATE_BASE).then(|| 0xd800 + (code - SURROGATE_BASE))
}

pub(crate) fn from_pair(high: u32, low: u32) -> char {
    char::from_u32(0x1_0000 + ((high - 0xd800) << 10) + (low - 0xdc00)).unwrap_or(char::REPLACEMENT_CHARACTER)
}

/// How many UTF-16 units a character takes. A lone surrogate is one.
pub(crate) fn char_len(char: char) -> usize {
    if u32::from(char) >= SURROGATE_BASE {
        1
    } else {
        char.len_utf16()
    }
}

/// `text.length`.
pub fn len(text: &str) -> usize {
    if text.is_ascii() {
        text.len()
    } else {
        text.chars().map(char_len).sum()
    }
}

/// `[...text].length`: Zod 4 measures `min` and `max` of a string this way.
pub fn code_point_len(text: &str) -> usize {
    text.chars().count()
}

/// The UTF-16 units of a string, lone surrogates included.
pub fn units(text: &str) -> Vec<u16> {
    let mut units = Vec::with_capacity(text.len());
    for char in text.chars() {
        match as_surrogate(char) {
            Some(unit) => units.push(unit as u16),
            None => units.extend_from_slice(char.encode_utf16(&mut [0; 2])),
        }
    }
    units
}

/// The string with these UTF-16 units. A lone surrogate becomes its stand-in.
pub fn from_units(units: &[u16]) -> String {
    char::decode_utf16(units.iter().copied())
        .map(|unit| {
            unit.unwrap_or_else(|lone| {
                let unit = u32::from(lone.unpaired_surrogate());
                char::from_u32(SURROGATE_BASE + (unit - 0xd800)).unwrap_or(char::REPLACEMENT_CHARACTER)
            })
        })
        .collect()
}

/// Two strings that JavaScript would join with `+`, where each may end or begin with half a pair:
/// halves that meet become one character again.
pub fn join_halves(text: String) -> String {
    if is_well_formed(&text) {
        text
    } else {
        from_units(&units(&text))
    }
}

/// `text.slice(start, end)`: negative positions count from the end, and a cut through an emoji leaves
/// a lone surrogate, as in JavaScript.
pub fn slice(text: &str, start: isize, end: Option<isize>) -> String {
    let length = len(text);
    let clamp = |at: isize| {
        if at < 0 {
            length.saturating_sub(at.unsigned_abs())
        } else {
            (at as usize).min(length)
        }
    };
    let (start, end) = (clamp(start), end.map_or(length, clamp));
    if start >= end {
        return String::new();
    }
    if length == text.len() {
        return text[start..end].to_owned();
    }
    let mut out = String::new();
    let mut at = 0;
    for char in text.chars() {
        if at >= end {
            break;
        }
        let width = char_len(char);
        if at >= start && at + width <= end {
            out.push(char);
        } else if width == 2 {
            let mut pair = [0; 2];
            char.encode_utf16(&mut pair);
            if at + 1 == start {
                out.push_str(&from_units(&pair[1..]));
            } else if at >= start {
                out.push_str(&from_units(&pair[..1]));
            }
        }
        at += width;
    }
    out
}

/// The byte offset in `text` of a position in UTF-16 units, clamped to the end. A position inside a
/// pair gives the start of that character.
pub fn byte_offset(text: &str, position: usize) -> usize {
    if text.is_ascii() {
        return position.min(text.len());
    }
    let mut at = 0;
    for (offset, char) in text.char_indices() {
        let next = at + char_len(char);
        if next > position {
            return offset;
        }
        at = next;
    }
    text.len()
}

/// `text.indexOf(search)`, in UTF-16 units.
pub fn index_of(text: &str, search: &str) -> Option<usize> {
    if !is_well_formed(search) {
        return find_units(&units(text), &units(search), 0);
    }
    text.find(search).map(|at| len(&text[..at]))
}

/// Finds half a pair inside a whole one, which only a search by units can.
fn find_units(text: &[u16], search: &[u16], from: usize) -> Option<usize> {
    text[from..]
        .windows(search.len())
        .position(|part| part == search)
        .map(|at| from + at)
}

/// `text.lastIndexOf(search)`, in UTF-16 units.
pub fn last_index_of(text: &str, search: &str) -> Option<usize> {
    if !is_well_formed(search) {
        let search = units(search);
        return units(text).windows(search.len()).rposition(|part| part == search);
    }
    text.rfind(search).map(|at| len(&text[..at]))
}

/// `text.charCodeAt(index)`; `None` for `NaN`.
pub fn char_code_at(text: &str, index: usize) -> Option<u16> {
    if text.is_ascii() {
        return text.as_bytes().get(index).map(|byte| u16::from(*byte));
    }
    let mut at = 0;
    for char in text.chars() {
        let width = char_len(char);
        if index < at + width {
            return match as_surrogate(char) {
                Some(unit) => Some(unit as u16),
                None => char.encode_utf16(&mut [0; 2]).get(index - at).copied(),
            };
        }
        at += width;
    }
    None
}

/// `a < b ? -1 : a > b ? 1 : 0`, and the order of `array.sort()`: by UTF-16 unit, which puts an emoji
/// before U+E000 to U+FFFF where Rust's own order puts it after.
pub fn compare(a: &str, b: &str) -> Ordering {
    if !is_well_formed(a) || !is_well_formed(b) {
        return units(a).cmp(&units(b));
    }
    // Every character outside the BMP starts with a surrogate, between U+D7FF and U+E000.
    let rank = |char: char| match u32::from(char) {
        code @ 0x1_0000.. => (0xd800, code),
        code => (code, 0),
    };
    let common = a.bytes().zip(b.bytes()).take_while(|(a, b)| a == b).count();
    let mut start = common;
    while !a.is_char_boundary(start) || !b.is_char_boundary(start) {
        start -= 1;
    }
    match (a[start..].chars().next(), b[start..].chars().next()) {
        (Some(a), Some(b)) => rank(a).cmp(&rank(b)),
        (a, b) => a.is_some().cmp(&b.is_some()),
    }
}

/// Node's default locale: the first of these variables that is set, even to nothing, without its character
/// set. That is ICU's rule; on Windows it asks the system instead, and this takes English.
fn default_locale(variable: impl Fn(&str) -> Option<String>) -> Locale {
    let named = ["LC_ALL", "LC_MESSAGES", "LANG"].into_iter().find_map(variable);
    let named = named.filter(|_| !cfg!(windows)).unwrap_or_default();
    let name = named.split(['.', '@']).next().unwrap_or_default().replace('_', "-");
    let language = name.split('-').next().unwrap_or_default();
    // `C`, and what is no locale, sort as English does.
    name.parse().or_else(|_| language.parse()).unwrap_or(locale!("en"))
}

/// `a.localeCompare(b)` with Node's default locale.
pub fn locale_compare(a: &str, b: &str) -> Ordering {
    static COLLATOR: LazyLock<Option<CollatorBorrowed<'static>>> = LazyLock::new(|| {
        let locale = default_locale(|name| Some(std::env::var_os(name)?.to_string_lossy().into_owned()));
        Collator::try_new(locale.into(), CollatorOptions::default()).ok()
    });
    match COLLATOR.as_ref() {
        Some(collator) => collator.compare(a, b),
        None => compare(a, b),
    }
}

/// What `trim` and `\s` take as white space. Unlike `char::is_whitespace` it has U+FEFF and not U+0085.
pub fn is_space(char: char) -> bool {
    char == '\u{feff}' || (char != '\u{85}' && char.is_whitespace())
}

/// `text.trim()`.
pub fn trim(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// `text.trimStart()`.
pub fn trim_start(text: &str) -> &str {
    text.trim_start_matches(is_space)
}

/// `text.trimEnd()`.
pub fn trim_end(text: &str) -> &str {
    text.trim_end_matches(is_space)
}

/// `text.padStart(length, fill)`.
pub fn pad_start(text: &str, length: usize, fill: &str) -> String {
    join_halves(format!("{}{text}", padding(text, length, fill)))
}

/// `text.padEnd(length, fill)`.
pub fn pad_end(text: &str, length: usize, fill: &str) -> String {
    join_halves(format!("{text}{}", padding(text, length, fill)))
}

fn padding(text: &str, length: usize, fill: &str) -> String {
    let missing = length.saturating_sub(len(text));
    let width = len(fill);
    if missing == 0 || width == 0 {
        return String::new();
    }
    slice(
        &join_halves(fill.repeat(missing.div_ceil(width))),
        0,
        Some(missing as isize),
    )
}

/// `text.split(separator)` for a string separator. An empty one splits into UTF-16 units.
pub fn split(text: &str, separator: &str) -> Vec<String> {
    if separator.is_empty() {
        return units(text)
            .iter()
            .map(|unit| from_units(std::slice::from_ref(unit)))
            .collect();
    }
    if !is_well_formed(separator) {
        let (text, separator) = (units(text), units(separator));
        let (mut parts, mut at) = (Vec::new(), 0);
        while let Some(found) = find_units(&text, &separator, at) {
            parts.push(from_units(&text[at..found]));
            at = found + separator.len();
        }
        parts.push(from_units(&text[at..]));
        return parts;
    }
    text.split(separator).map(str::to_owned).collect()
}

/// `text.normalize("NFC")`.
pub fn nfc(text: &str) -> String {
    text.nfc().collect()
}

/// `text.normalize("NFD")`.
pub fn nfd(text: &str) -> String {
    text.nfd().collect()
}

/// `text.normalize("NFKC")`.
pub fn nfkc(text: &str) -> String {
    text.nfkc().collect()
}

/// `text.normalize("NFKD")`.
pub fn nfkd(text: &str) -> String {
    text.nfkd().collect()
}

/// `text.isWellFormed()`.
pub fn is_well_formed(text: &str) -> bool {
    !text.chars().any(|char| as_surrogate(char).is_some())
}

/// The text as `Buffer.from(text)`, `fs.writeFile` and `hash.update` encode it: a lone surrogate
/// becomes U+FFFD. Use it wherever text leaves as bytes other than through [`crate::json`].
pub fn to_utf8(text: &str) -> Cow<'_, str> {
    if is_well_formed(text) {
        return Cow::Borrowed(text);
    }
    let replace = |char| {
        if as_surrogate(char).is_some() {
            char::REPLACEMENT_CHARACTER
        } else {
            char
        }
    };
    Cow::Owned(text.chars().map(replace).collect())
}

/// `Buffer.byteLength(text)`.
pub fn byte_len(text: &str) -> usize {
    text.len() - text.chars().filter(|char| as_surrogate(*char).is_some()).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted(variables: &[(&str, &str)]) -> String {
        let value = |name: &str| {
            variables
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
        };
        let collator = Collator::try_new(default_locale(value).into(), CollatorOptions::default()).unwrap();
        let mut words = ["Z", "b", "B", "ä", "aa", "cz", "ch", "ı", "i"];
        words.sort_by(|a, b| collator.compare(a, b));
        words.join(" ")
    }

    // Each is the order Node gives with these variables.
    #[test]
    #[cfg(not(windows))]
    fn the_environment_names_the_language_that_words_are_sorted_in() {
        const ENGLISH: &str = "ä aa b B ch cz i ı Z";
        const DANISH: &str = "B b ch cz i ı Z ä aa";
        for name in [
            "C",
            "POSIX",
            "C.UTF-8",
            "en_US.UTF-8",
            "de_DE@euro",
            "",
            "_",
            "bogus",
            "xx_YY",
        ] {
            assert_eq!(sorted(&[("LC_ALL", name)]), ENGLISH, "{name}");
        }
        for name in ["da_DK.UTF-8", "da-DK", "DA_dk", "da_DKK", "da"] {
            assert_eq!(sorted(&[("LANG", name)]), DANISH, "{name}");
        }
        assert_eq!(sorted(&[("LANG", "cs_CZ.UTF-8")]), "ä aa b B cz ch i ı Z");
        assert_eq!(sorted(&[("LANG", "tr_TR.UTF-8")]), "ä aa b B ch cz ı i Z");
        assert_eq!(sorted(&[]), ENGLISH);
        assert_eq!(sorted(&[("LC_MESSAGES", "da_DK"), ("LANG", "cs_CZ")]), DANISH);
        assert_eq!(sorted(&[("LC_ALL", ""), ("LANG", "da_DK")]), ENGLISH);
        assert_eq!(sorted(&[("LC_COLLATE", "da_DK")]), ENGLISH);
    }
}
