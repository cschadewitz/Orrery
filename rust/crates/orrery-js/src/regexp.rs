//! `RegExp`, run by an engine that takes JavaScript's syntax as it is.
//!
//! Without the `u` or `v` flag JavaScript matches UTF-16 units, so `^.$` does not match an emoji.
//! That is kept: a text with characters outside the BMP is matched as units, and so is every text by a
//! pattern that names one, or half of one.

use crate::SyntaxError;
use crate::string;
use regress::Match;
use std::borrow::Cow;
use std::fmt;
use std::sync::{Arc, LazyLock};

mod engine;
mod folding;
mod tokens;

use engine::Engine;

const BACKSLASH: u32 = '\\' as u32;
const U: u32 = 'u' as u32;
const BRACE: u32 = '{' as u32;
const PLUS: u32 = '+' as u32;

/// A compiled pattern. There is no `lastIndex`: `test` and `exec` always start where they are told.
#[derive(Clone)]
pub struct RegExp {
    source: String,
    flags: String,
    engine: Engine,
    /// With the `i` flag, the same pattern for a text with a letter that the engine wrongly joins with
    /// another.
    apart: Option<Arc<Apart>>,
    /// The pattern names half of a character, which only units can match.
    halves: bool,
    global: bool,
    sticky: bool,
}

type Apart = LazyLock<Option<Engine>, Box<dyn FnOnce() -> Option<Engine> + Send + Sync>>;

/// What `exec` gives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegExpMatch {
    /// Where the match begins, in UTF-16 units: JavaScript's `match.index`.
    pub index: usize,
    /// Where the match begins and ends in the text's bytes, for slicing it in Rust.
    pub bytes: std::ops::Range<usize>,
    groups: Vec<Option<String>>,
    /// Every named group, with its place where it took part.
    names: Vec<(String, Option<usize>)>,
    end: usize,
}

impl RegExpMatch {
    /// `match[index]`; 0 is the whole match.
    pub fn get(&self, index: usize) -> Option<&str> {
        self.groups.get(index)?.as_deref()
    }

    /// `match.length`: the whole match and every group, taken part or not.
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.groups.len()
    }

    /// The whole match, `match[0]`.
    pub fn text(&self) -> &str {
        self.get(0).unwrap_or_default()
    }

    /// `match.groups.name`.
    pub fn name(&self, name: &str) -> Option<&str> {
        // A name may stand in several alternatives; the one that took part has a value.
        self.names
            .iter()
            .filter(|(group, _)| group == name)
            .find_map(|(_, index)| self.get((*index)?))
    }
}

impl fmt::Debug for RegExp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// `String(regexp)`: `/source/flags`.
impl fmt::Display for RegExp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "/{}/{}", self.source(), self.flags)
    }
}

impl RegExp {
    /// `new RegExp(pattern, flags)`.
    pub fn new(pattern: &str, flags: &str) -> Result<Self, SyntaxError> {
        let mut seen = String::new();
        for flag in flags.chars() {
            if !"dgimsuvy".contains(flag)
                || seen.contains(flag)
                || (seen.contains('u') && flag == 'v')
                || (seen.contains('v') && flag == 'u')
            {
                return Err(SyntaxError::new(format!(
                    "Invalid flags supplied to RegExp constructor '{flags}'"
                )));
            }
            seen.push(flag);
        }
        let invalid =
            |reason: &str| SyntaxError::new(format!("Invalid regular expression: /{pattern}/{flags}: {reason}"));
        let unicode = seen.contains(['u', 'v']);
        let nested = seen.contains('v');
        let elements = tokens::halved(tokens::clamped(elements(pattern, unicode, nested), nested), nested);
        if unicode && signs_an_escape(&elements) {
            return Err(invalid("Invalid Unicode escape"));
        }
        if tokens::has_too_many_captures(&elements, nested) {
            return Err(invalid("Too many captures"));
        }
        let engine = Engine::new(&elements, &seen).map_err(|error| invalid(reason(pattern, &error.text)))?;
        let mut apart = None;
        if seen.contains('i') && !unicode {
            let (elements, flags) = (elements.clone(), seen.clone());
            let compile = move || Engine::new(&folding::kept_apart(&elements)?, &flags).ok();
            apart = Some(Arc::new(Apart::new(Box::new(compile))));
        }
        if repeats_an_assertion(pattern) {
            return Err(invalid("Nothing to repeat"));
        }
        if !unicode && tokens::refers_in_a_class(&elements) {
            return Err(invalid("Invalid escape"));
        }
        let mut sorted: Vec<char> = seen.chars().collect();
        sorted.sort_unstable();
        Ok(Self {
            source: pattern.to_owned(),
            flags: sorted.into_iter().collect(),
            engine,
            apart,
            halves: elements.iter().any(|element| (0xd800..0xe000).contains(element)) || escapes_a_half(pattern),
            global: seen.contains('g'),
            sticky: seen.contains('y'),
        })
    }

    /// `regexp.source`: `/` and line ends are escaped, and an empty pattern is `(?:)`.
    pub fn source(&self) -> Cow<'_, str> {
        if self.source.is_empty() {
            return Cow::Borrowed("(?:)");
        }
        if !self.source.contains(['/', '\n', '\r', '\u{2028}', '\u{2029}']) {
            return Cow::Borrowed(&self.source);
        }
        let mut out = String::with_capacity(self.source.len() + 2);
        let (mut escaped, mut class) = (false, false);
        for char in self.source.chars() {
            match char {
                '/' if !escaped && !class => out.push_str("\\/"),
                '\n' | '\r' | '\u{2028}' | '\u{2029}' => {
                    if escaped {
                        out.pop();
                    }
                    out.push_str(match char {
                        '\n' => "\\n",
                        '\r' => "\\r",
                        '\u{2028}' => "\\u2028",
                        _ => "\\u2029",
                    });
                }
                _ => out.push(char),
            }
            if escaped {
                escaped = false;
            } else {
                match char {
                    '\\' => escaped = true,
                    '[' => class = true,
                    ']' => class = false,
                    _ => {}
                }
            }
        }
        Cow::Owned(out)
    }

    /// `regexp.flags`.
    pub fn flags(&self) -> &str {
        &self.flags
    }

    /// `regexp.test(text)`.
    pub fn test(&self, text: &str) -> bool {
        if self.sticky || self.halves || !text.is_ascii() {
            return self.exec(text).is_some();
        }
        // Without the copies of what was found: schemas ask this of every id they read.
        self.engine_for(text).in_text(text, 0).next().is_some()
    }

    /// `regexp.exec(text)`, `text.match(regexp)` without `g`.
    pub fn exec(&self, text: &str) -> Option<RegExpMatch> {
        self.exec_from(text, 0)
    }

    /// `regexp.lastIndex = from; regexp.exec(text)`, `from` in UTF-16 units.
    pub fn exec_from(&self, text: &str, from: usize) -> Option<RegExpMatch> {
        self.matches(text, from).next()
    }

    /// `text.matchAll(regexp)`.
    pub fn match_all(&self, text: &str) -> Vec<RegExpMatch> {
        self.matches(text, 0).collect()
    }

    /// `text.search(regexp)`; `None` for -1.
    pub fn search(&self, text: &str) -> Option<usize> {
        self.exec(text).map(|found| found.index)
    }

    /// `text.replace(regexp, replacement)`, with `$1`, `$<name>`, `$&`, `` $` ``, `$'` and `$$`. Every
    /// match with the `g` flag, else the first.
    pub fn replace(&self, text: &str, replacement: &str) -> String {
        self.replace_with(text, |found| expand(replacement, text, found))
    }

    /// `text.replace(regexp, (match) => ...)`.
    pub fn replace_with(&self, text: &str, mut replace: impl FnMut(&RegExpMatch) -> String) -> String {
        let found: Vec<RegExpMatch> = if self.global {
            self.match_all(text)
        } else {
            self.exec(text).into_iter().collect()
        };
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        for found in &found {
            out.push_str(&between(text, at, found.index));
            out.push_str(&replace(found));
            at = found.end;
        }
        out.push_str(&between(text, at, usize::MAX));
        string::join_halves(out)
    }

    /// `text.split(regexp)`, with the captured groups between the parts.
    pub fn split(&self, text: &str) -> Vec<Option<String>> {
        if text.is_empty() {
            return if self.test(text) {
                Vec::new()
            } else {
                vec![Some(String::new())]
            };
        }
        let length = string::len(text);
        let mut parts = Vec::new();
        let mut at = 0;
        for found in self.matches(text, 0) {
            // An empty match at the end of the last part, or at the end of the text, splits nothing.
            if found.index >= length || found.end == at {
                continue;
            }
            parts.push(Some(between(text, at, found.index)));
            parts.extend(found.groups.iter().skip(1).cloned());
            at = found.end;
        }
        parts.push(Some(between(text, at, length)));
        parts
    }

    /// The compiled pattern for this text.
    fn engine_for(&self, text: &str) -> &Engine {
        let apart = self
            .apart
            .as_ref()
            .filter(|_| (!text.is_ascii() && text.contains(folding::alone)) || folding::may_name_one(&self.source));
        apart.and_then(|apart| apart.as_ref().as_ref()).unwrap_or(&self.engine)
    }

    fn matches<'a>(&'a self, text: &'a str, from: usize) -> Box<dyn Iterator<Item = RegExpMatch> + 'a> {
        let engine = self.engine_for(text);
        let wide = self.halves || (!text.is_ascii() && text.chars().any(|char| u32::from(char) > 0xffff));
        let found: Box<dyn Iterator<Item = RegExpMatch> + 'a> = if wide {
            let units = string::units(text);
            if from > units.len() {
                return Box::new(std::iter::empty());
            }
            Box::new(engine.in_units(&units, from).into_iter().map(move |found| {
                let group = |range: std::ops::Range<usize>| string::from_units(&units[range]);
                let bytes = string::byte_offset(text, found.start())..string::byte_offset(text, found.end());
                capture(&found, found.start(), found.end(), bytes, group)
            }))
        } else {
            if from > string::len(text) {
                return Box::new(std::iter::empty());
            }
            let found = engine.in_text(text, string::byte_offset(text, from));
            Box::new(found.map(move |found| {
                let index = string::len(&text[..found.start()]);
                let end = index + string::len(&text[found.range()]);
                capture(&found, index, end, found.range(), |range| text[range].to_owned())
            }))
        };
        if !self.sticky {
            return found;
        }
        let mut next = from;
        Box::new(found.take_while(move |found| {
            let here = found.index == next;
            next = found.end;
            here
        }))
    }
}

fn capture(
    found: &Match,
    index: usize,
    end: usize,
    bytes: std::ops::Range<usize>,
    text: impl Fn(std::ops::Range<usize>) -> String,
) -> RegExpMatch {
    let groups: Vec<Option<std::ops::Range<usize>>> = found.groups().collect();
    let names = found
        .named_groups()
        .map(|(name, range)| {
            let place = |range| groups.iter().skip(1).position(|group| group.as_ref() == Some(&range));
            (name.to_owned(), range.and_then(place).map(|at| at + 1))
        })
        .collect();
    RegExpMatch {
        index,
        bytes,
        end,
        names,
        groups: groups.into_iter().map(|group| group.map(&text)).collect(),
    }
}

fn between(text: &str, from: usize, to: usize) -> String {
    string::slice(text, from as isize, Some(to.min(isize::MAX as usize) as isize))
}

fn expand(replacement: &str, text: &str, found: &RegExpMatch) -> String {
    let mut out = String::new();
    let mut rest = replacement;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let bytes = rest.as_bytes();
        let digit = |at: usize| {
            bytes
                .get(at)
                .filter(|digit| digit.is_ascii_digit())
                .map(|digit| usize::from(digit - b'0'))
        };
        match bytes.first() {
            Some(b'$') => out.push('$'),
            Some(b'&') => out.push_str(found.text()),
            Some(b'`') => out.push_str(&between(text, 0, found.index)),
            Some(b'\'') => out.push_str(&between(text, found.end, usize::MAX)),
            Some(b'0'..=b'9') => {
                let one = digit(0).unwrap_or_default();
                let two = digit(1)
                    .map(|low| one * 10 + low)
                    .filter(|two| (1..found.groups.len()).contains(two));
                let (group, width) = match two {
                    Some(two) => (two, 2),
                    None if (1..found.groups.len()).contains(&one) => (one, 1),
                    None => {
                        out.push('$');
                        continue;
                    }
                };
                out.push_str(found.get(group).unwrap_or_default());
                rest = &rest[width..];
                continue;
            }
            Some(b'<') if !found.names.is_empty() => {
                if let Some(end) = rest.find('>') {
                    out.push_str(found.name(&rest[1..end]).unwrap_or_default());
                    rest = &rest[end + 1..];
                } else {
                    out.push('$');
                }
                continue;
            }
            _ => {
                out.push('$');
                continue;
            }
        }
        rest = &rest[1..];
    }
    out.push_str(rest);
    out
}

/// What JavaScript reads a pattern as: code points with the `u` or `v` flag, else UTF-16 units.
fn elements(pattern: &str, unicode: bool, nested: bool) -> Vec<u32> {
    let units = string::units(pattern);
    if unicode {
        let points = char::decode_utf16(units)
            .map(|char| char.map_or_else(|half| half.unpaired_surrogate().into(), u32::from))
            .collect();
        return halves_apart(&tokens::plainly_named(points, nested));
    }
    let units = tokens::plainly_named(units.into_iter().map(u32::from).collect(), nested);
    // Three escapes the engine reads as whole characters though the flag is not there: half of a character
    // joins the half that follows it, and `\u{61}` and `\u+061`, which are the letter u and then `{61}` or
    // `+061`, are an `a`.
    let mut elements = Vec::with_capacity(units.len());
    let mut rest = units.as_slice();
    while let [first, after @ ..] = rest {
        let escape = (*first == BACKSLASH).then_some(after);
        if let Some([next, ..]) = escape {
            if let Some(half) = escaped_half(after) {
                elements.push(half);
                rest = &after[5..];
                continue;
            }
            if !matches!(after, [U, BRACE | PLUS, ..]) {
                elements.push(*first);
            }
            elements.push(*next);
            rest = &after[1..];
            continue;
        }
        elements.push(*first);
        rest = after;
    }
    elements
}

/// The pattern, for the `u` or `v` flag, with the first half of a character itself in place of its escape
/// where another `\u` follows that is not the second half: the engine loses that one's `\u`.
fn halves_apart(pattern: &[u32]) -> Vec<u32> {
    let mut apart = Vec::with_capacity(pattern.len());
    let mut rest = pattern;
    while let [first, after @ ..] = rest {
        if *first != BACKSLASH {
            apart.push(*first);
            rest = after;
            continue;
        }
        let half = escaped_half(after).filter(|half| *half < 0xdc00);
        if let (Some(half), Some([BACKSLASH, next @ ..])) = (half, after.get(5..))
            && next.first() == Some(&U)
            && escaped_half(next).is_none_or(|next| next < 0xdc00)
        {
            apart.push(half);
            rest = &after[5..];
            continue;
        }
        let (escape, after) = rest.split_at(rest.len().min(2));
        apart.extend(escape);
        rest = after;
    }
    apart
}

/// The half of a character that `ud83d`, the rest of an escape, stands for.
fn escaped_half(escape: &[u32]) -> Option<u32> {
    tokens::unit(escape).filter(|unit| (0xd800..0xe000).contains(unit))
}

/// Whether the number of a `\u` escape has a sign, which the engine lets pass and JavaScript refuses with the
/// `u` or `v` flag.
fn signs_an_escape(mut pattern: &[u32]) -> bool {
    while let [first, after @ ..] = pattern {
        pattern = after;
        if *first == BACKSLASH {
            if matches!(after, [U, PLUS, ..] | [U, BRACE, PLUS, ..]) {
                return true;
            }
            pattern = after.get(1..).unwrap_or_default();
        }
    }
    false
}

/// Whether the pattern may hold an escape such as `\ud83d`.
fn escapes_a_half(pattern: &str) -> bool {
    pattern.split("\\u").skip(1).any(|after| {
        matches!(
            after.as_bytes(),
            [b'd' | b'D', b'8' | b'9' | b'a'..=b'f' | b'A'..=b'F', ..]
        )
    })
}

/// Whether a quantifier follows `\b` or `\B`, which the engine lets pass and JavaScript refuses.
fn repeats_an_assertion(pattern: &str) -> bool {
    let (mut class, mut chars) = (false, pattern.chars());
    while let Some(char) = chars.next() {
        match char {
            '\\' => {
                let escaped = chars.next();
                if !class && matches!(escaped, Some('b' | 'B')) && starts_with_quantifier(chars.as_str()) {
                    return true;
                }
            }
            '[' => class = true,
            ']' => class = false,
            _ => {}
        }
    }
    false
}

/// `*`, `+`, `?`, `{2}`, `{2,}` or `{2,3}`. Any other `{` is a character.
fn starts_with_quantifier(rest: &str) -> bool {
    let Some(braced) = rest.strip_prefix('{') else {
        return rest.starts_with(['*', '+', '?']);
    };
    let number = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    braced
        .split_once('}')
        .is_some_and(|(range, _)| match range.split_once(',') {
            Some((least, most)) => number(least) && (most.is_empty() || number(most)),
            None => number(range),
        })
}

/// The engine's reason in V8's words, as far as the pattern tells which of V8's reasons it is.
fn reason<'a>(pattern: &str, text: &'a str) -> &'a str {
    match text {
        // The engine says this for a missing parenthesis as well as for one too many.
        "Unbalanced parenthesis" if opens(pattern) > 0 => "Unterminated group",
        "Unbalanced parenthesis" => "Unmatched ')'",
        "Unbalanced bracket" => "Unterminated character class",
        "Quantifier not allowed here" | "Invalid atom character" | "Invalid braced quantifier" => "Nothing to repeat",
        "Invalid quantifier" => "numbers out of order in {} quantifier",
        "Incomplete escape" => "\\ at end of pattern",
        "Invalid token at named capture group identifier" if pattern.ends_with("(?") => "Invalid group",
        "Invalid token at named capture group identifier" => "Invalid capture group name",
        "Range values reversed, start char code is greater than end char code." => {
            "Range out of order in character class"
        }
        "Invalid character range" => "Invalid character class",
        "Invalid group modifier" => "Invalid group",
        "Invalid unicode escape" => "Invalid Unicode escape",
        "Invalid character escape" => "Invalid escape",
        text if text.starts_with("Backreference to invalid named capture group") => "Invalid named capture referenced",
        _ => text,
    }
}

/// How many groups the pattern opens and does not close.
fn opens(pattern: &str) -> i32 {
    let (mut open, mut class, mut escaped) = (0, false, false);
    for char in pattern.chars() {
        match char {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '[' => class = true,
            ']' => class = false,
            '(' if !class => open += 1,
            ')' if !class => open -= 1,
            _ => {}
        }
    }
    open
}

/// `text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")`, the usual way to quote a text for a pattern.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for char in text.chars() {
        if ".*+?^${}()|[]\\".contains(char) {
            out.push('\\');
        }
        out.push(char);
    }
    out
}

/// A pattern written in the source, compiled once: `regexp!(r"^\d+$").test(text)`, `regexp!("a", "gi")`.
#[macro_export]
macro_rules! regexp {
    ($pattern:expr) => {
        $crate::regexp!($pattern, "")
    };
    ($pattern:expr, $flags:expr) => {{
        static PATTERN: ::std::sync::LazyLock<$crate::regexp::RegExp> =
            ::std::sync::LazyLock::new(|| match $crate::regexp::RegExp::new($pattern, $flags) {
                Ok(pattern) => pattern,
                Err(error) => panic!("{error}"),
            });
        &*PATTERN
    }};
}

#[cfg(test)]
mod tests {
    use super::RegExp;

    #[test]
    fn a_long_list_of_alternatives_is_read_in_order_and_takes_no_deep_stack() {
        let words: Vec<_> = (0..32_767).map(|word| format!("w{word}(x)?")).collect();
        let list = format!("^(?:{})$", words.join("|"));
        let short = std::thread::Builder::new().stack_size(1024 * 1024);
        let done = short.spawn(move || {
            let list = RegExp::new(&list, "").unwrap();
            let found = list.exec("w32766x").unwrap();
            // Each group is still at its own place.
            assert_eq!((found.len(), found.get(32_767)), (32_768, Some("x")));
            assert!(!list.test("w32767"));
            // The first that fits, not the longest.
            let first = RegExp::new(&"a|ab|".repeat(200_000), "").unwrap();
            assert_eq!(first.exec("ab").unwrap().text(), "a");
            RegExp::new(&"(a)".repeat(32_768), "").unwrap_err();
            for broken in ["(a|", "a|b)|"] {
                RegExp::new(&broken.repeat(100), "").unwrap_err();
            }
        });
        done.unwrap().join().unwrap();
    }

    #[test]
    fn a_named_group_that_took_no_part_is_replaced_by_nothing() {
        let named = RegExp::new("(?<a>x)|y", "g").unwrap();
        assert_eq!(named.replace("xy", "[$<a>|$<b>]"), "[x|][|]");
        // Without any named group, `$<` stands for itself.
        let plain = RegExp::new("(x)|y", "g").unwrap();
        assert_eq!(plain.replace("xy", "[$<a>]"), "[$<a>][$<a>]");
    }

    #[test]
    fn refuses_a_bad_pattern_in_v8s_words() {
        for (pattern, reason) in [
            ("(", "Unterminated group"),
            (")", "Unmatched ')'"),
            ("[", "Unterminated character class"),
            ("*", "Nothing to repeat"),
            ("a{2,1}", "numbers out of order in {} quantifier"),
            ("\\", "\\ at end of pattern"),
            ("(?<1>x)", "Invalid capture group name"),
            ("[b-a]", "Range out of order in character class"),
            ("(?a)", "Invalid group"),
            (r"(?<a>x)[\k<a>]", "Invalid escape"),
            (r"[\k](?<a>x)", "Invalid escape"),
        ] {
            let error = RegExp::new(pattern, "").unwrap_err().message;
            assert_eq!(error, format!("Invalid regular expression: /{pattern}/: {reason}"));
        }
        for pattern in [r"\ud83d\u", r"\ud83d\u_", r"\ud83d\u07"] {
            let error = RegExp::new(pattern, "u").unwrap_err().message;
            assert_eq!(
                error,
                format!("Invalid regular expression: /{pattern}/u: Invalid Unicode escape")
            );
        }
        assert_eq!(
            RegExp::new("a", "gg").unwrap_err().message,
            "Invalid flags supplied to RegExp constructor 'gg'"
        );
    }

    /// Each answer is Node's.
    #[test]
    fn a_pattern_is_read_in_units_without_the_u_flag() {
        let half = crate::string::from_units(&[0xd83d]);
        for (pattern, flags, text, found) in [
            ("^😀$", "", "😀", true),
            ("^😀$", "u", "😀", true),
            ("^[😀]$", "", "😀", false),
            ("^[😀]{2}$", "", "😀", true),
            ("^[😀]$", "u", "😀", true),
            ("^😀+$", "", "😀😀", false),
            ("^😀+$", "u", "😀😀", true),
            ("^(?:😀)+$", "", "😀😀", true),
            ("[a-😀]", "", "m", true),
            ("[a-😀]", "u", "\u{ffff}", true),
            ("[a-😀]", "", "\u{ffff}", false),
            ("[^😀]", "", "😀", false),
            (&half, "", "😀", true),
            (&half, "u", "😀", false),
            (&half, "u", &half, true),
            (&half, "", &half, true),
            // The escape of half a character, and one after it that is not its other half.
            (r"^\ud83d\ude00$", "u", "😀", true),
            (r"^\ud83d\u0041$", "u", &format!("{half}A"), true),
            (r"^\ud83d\u0041$", "u", &format!("{half}0041"), false),
            (r"^\ud83d\u{1f600}{2}$", "u", &format!("{half}😀😀"), true),
            (r"^\ud83d\ud83d\ude00$", "u", &format!("{half}😀"), true),
            (r"^\\ud83d\u0041$", "u", r"\ud83dA", true),
            (r"[\k](k)", "", "kk", true),
            (r"[(?<a>.)\k]+$", "", "<k", true),
        ] {
            assert_eq!(
                RegExp::new(pattern, flags).unwrap().test(text),
                found,
                "/{pattern}/{flags} {text}"
            );
        }
    }

    #[test]
    fn a_static_pattern_is_compiled_once() {
        let matches = |text: &str| crate::regexp!(r"^\d+$").test(text);
        assert!(matches("12"));
        assert!(!matches("1x"));
        assert_eq!(crate::regexp!("a/b", "gi").to_string(), "/a\\/b/gi");
    }
}
