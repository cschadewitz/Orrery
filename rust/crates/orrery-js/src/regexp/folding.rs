//! The letters that the `i` flag must not join with others.
//!
//! Without the `u` or `v` flag JavaScript compares letters by their upper case, where a letter past ASCII
//! never becomes an ASCII one and one whose upper case is several letters stays as it is. The engine goes by
//! Unicode's case folding in places: it lets `/i/i` match `ı`, `/[a-z]/i` match `ſ` and the Kelvin sign. For
//! a text with one of those letters the pattern is therefore written so that they match only themselves.

use super::tokens::{Kind, tokens};

/// The letters that match nothing but themselves here, and which case folding, or the engine, joins with
/// another.
const ALONE: [(char, char); 18] = [
    ('\u{df}', '\u{df}'),
    ('\u{131}', '\u{131}'),
    ('\u{17f}', '\u{17f}'),
    ('\u{390}', '\u{390}'),
    ('\u{3b0}', '\u{3b0}'),
    ('\u{3f4}', '\u{3f4}'),
    ('\u{1e9e}', '\u{1e9e}'),
    ('\u{1f80}', '\u{1faf}'),
    ('\u{1fb3}', '\u{1fb3}'),
    ('\u{1fbc}', '\u{1fbc}'),
    ('\u{1fc3}', '\u{1fc3}'),
    ('\u{1fcc}', '\u{1fcc}'),
    ('\u{1fd3}', '\u{1fd3}'),
    ('\u{1fe3}', '\u{1fe3}'),
    ('\u{1ff3}', '\u{1ff3}'),
    ('\u{1ffc}', '\u{1ffc}'),
    ('\u{2126}', '\u{212b}'),
    ('\u{fb05}', '\u{fb06}'),
];

pub(super) fn alone(char: char) -> bool {
    ALONE.iter().any(|(first, last)| (*first..=*last).contains(&char))
}

/// Whether the pattern may name one of them, itself or in a range. A pattern that is ASCII without `\u` does
/// not.
pub(super) fn may_name_one(pattern: &str) -> bool {
    !pattern.is_ascii() || pattern.contains("\\u")
}

/// The pattern that keeps them apart. `None` for one that switches the `i` flag in a group.
///
/// Two things are left as the engine does them. A class that names one of these letters (or `\W`, which has
/// some) beside others matches what the engine joins with it as well: `[ſ]` matches `s`. And a backreference
/// compares by the engine's upper case.
pub(super) fn kept_apart(pattern: &[u32]) -> Option<Vec<u32>> {
    let these: String = ALONE.iter().flat_map(|(first, last)| [*first, '-', *last]).collect();
    // What stands for a set of letters: for these it is asked without the flag.
    let set = [
        format!("(?:(?!(?-i:[{these}]))"),
        format!("|(?=(?-i:[{these}]))(?-i:"),
        "))".to_owned(),
    ];
    let set = [&*set[0], &*set[1], &*set[2]];
    let as_it_is = ["(?-i:", ")"];
    let mut out = Vec::with_capacity(pattern.len() * 4);
    let mut put = |around: &[&str], token: &[u32]| {
        for (index, text) in around.iter().enumerate() {
            if index > 0 {
                out.extend(token);
            }
            out.extend(text.chars().map(u32::from));
        }
    };
    for (kind, token) in tokens(pattern, false) {
        let char = |index: usize| token.get(index).copied().and_then(char::from_u32);
        let letter = match kind {
            Kind::Char => char(0),
            Kind::Escape => named(token),
            _ => None,
        };
        match (kind, letter) {
            (_, Some('i' | 'I')) => put(&["(?-i:[iI])"], &[]),
            (_, Some('s' | 'S')) => put(&["(?-i:[sS])"], &[]),
            (_, Some(letter)) if alone(letter) => put(&as_it_is, token),
            (Kind::Class, _) => put(&set, token),
            (Kind::Escape, _) if matches!(char(1), Some('w' | 'W' | 'S' | 'D')) => put(&set, token),
            (Kind::Open, _) if matches!(char(2), Some('i' | 'm' | 's' | '-')) => return None,
            _ => put(&["", ""], token),
        }
    }
    Some(out)
}

/// The letter that an escape is another way to write.
fn named(escape: &[u32]) -> Option<char> {
    let letter = |element: &u32| char::from_u32(*element);
    match escape {
        [_, one] => letter(one).filter(|one| matches!(one, 'i' | 'I')),
        [_, form, digits @ ..] if matches!(letter(form), Some('x' | 'u')) => {
            let digits: Option<String> = digits.iter().map(letter).collect();
            char::from_u32(u32::from_str_radix(&digits?, 16).ok()?)
        }
        _ => None,
    }
}
