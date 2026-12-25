//! What a pattern is made of, as far as rewriting it needs to know.

/// The largest bound of a quantifier: V8 takes any larger number for it.
const MOST: u64 = 2_147_483_647;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Kind {
    /// One character that stands for itself, or an operator.
    Char,
    /// `\d`, `\x41`, `\k<name>`, `\/`.
    Escape,
    /// `[...]`, with what is nested in it.
    Class,
    /// `(`, `(?:`, `(?<name>`: up to where the group's own pattern begins.
    Open,
    /// `{2}`, `{2,}`, `{2,3}`.
    Bounds,
}

pub(super) type Token<'a> = (Kind, &'a [u32]);

fn is(element: u32, ascii: u8) -> bool {
    element == u32::from(ascii)
}

fn digits(elements: &[u32]) -> usize {
    let digit = |element: &&u32| (u32::from(b'0')..=u32::from(b'9')).contains(*element);
    elements.iter().take_while(digit).count()
}

/// The pattern's tokens in order; together they are the whole pattern. `nested`: a class may hold others,
/// as with the `v` flag.
pub(super) fn tokens(pattern: &[u32], nested: bool) -> Vec<Token<'_>> {
    let mut found = Vec::new();
    let mut rest = pattern;
    while let [first, after @ ..] = rest {
        let (kind, length) = match u8::try_from(*first) {
            Ok(b'\\') => (Kind::Escape, 1 + escape(after)),
            Ok(b'[') => (Kind::Class, class(rest, nested)),
            Ok(b'(') => (Kind::Open, 1 + open(after)),
            Ok(b'{') => match bounds(after) {
                Some(length) => (Kind::Bounds, 1 + length),
                None => (Kind::Char, 1),
            },
            _ => (Kind::Char, 1),
        };
        let (token, after) = rest.split_at(length.min(rest.len()));
        found.push((kind, token));
        rest = after;
    }
    found
}

/// How long the escape is after its `\`.
fn escape(after: &[u32]) -> usize {
    let hex = |count: usize| {
        let digits = after.get(1..=count);
        let hex = |element: &u32| char::from_u32(*element).is_some_and(|char| char.is_ascii_hexdigit());
        if digits.is_some_and(|digits| digits.iter().all(hex)) {
            1 + count
        } else {
            1
        }
    };
    match after.first().map(|first| u8::try_from(*first)) {
        Some(Ok(b'x')) => hex(2),
        Some(Ok(b'u')) => hex(4),
        Some(Ok(b'c')) => 2,
        Some(Ok(b'k')) => named(&after[1..]).map_or(1, |length| 1 + length),
        _ => 1,
    }
}

/// How long `<name>` is, if that is what comes.
fn named(after: &[u32]) -> Option<usize> {
    let end = after.iter().position(|element| is(*element, b'>'))?;
    is(*after.first()?, b'<').then_some(end + 1)
}

fn class(rest: &[u32], nested: bool) -> usize {
    let (mut at, mut depth) = (0, 0);
    while let Some(element) = rest.get(at) {
        match u8::try_from(*element) {
            Ok(b'\\') => at += 1,
            Ok(b'[') if nested || depth == 0 => depth += 1,
            Ok(b']') => depth -= 1,
            _ => {}
        }
        at += 1;
        if depth == 0 {
            break;
        }
    }
    at
}

/// How long the opening is after its `(`.
fn open(after: &[u32]) -> usize {
    if !after.first().is_some_and(|first| is(*first, b'?')) {
        return 0;
    }
    match after.get(1..).unwrap_or_default() {
        [angle, next, ..] if is(*angle, b'<') && (is(*next, b'=') || is(*next, b'!')) => 3,
        name @ [angle, ..] if is(*angle, b'<') => 1 + named(name).unwrap_or(1),
        [_, ..] => 2,
        [] => 1,
    }
}

/// How long `2,3}` is, if that is what comes.
fn bounds(after: &[u32]) -> Option<usize> {
    let least = digits(after);
    let mut length = least;
    if after.get(length).is_some_and(|element| is(*element, b',')) {
        length += 1 + digits(&after[length + 1..]);
    }
    (least > 0 && after.get(length).is_some_and(|element| is(*element, b'}'))).then_some(length + 1)
}

/// The pattern with every bound of a quantifier that is past what V8 counts to set to the most it does, so
/// that `x{2147483648,2147483647}` is not out of order.
pub(super) fn clamped(pattern: Vec<u32>, nested: bool) -> Vec<u32> {
    let long = |(kind, token): &Token<'_>| *kind == Kind::Bounds && token.len() > 10;
    let tokens = tokens(&pattern, nested);
    if !tokens.iter().any(long) {
        return pattern;
    }
    let mut out = Vec::with_capacity(pattern.len());
    for token in tokens {
        if !long(&token) {
            out.extend(token.1);
            continue;
        }
        let mut rest = token.1;
        while let Some(first) = rest.first() {
            let (number, after) = rest.split_at(digits(rest));
            if number.is_empty() {
                out.push(*first);
                rest = &rest[1..];
                continue;
            }
            let value = number.iter().fold(0_u64, |value, digit| {
                (value * 10 + u64::from(*digit - u32::from(b'0'))).min(MOST)
            });
            out.extend(value.to_string().bytes().map(u32::from));
            rest = after;
        }
    }
    out
}

/// Whether a group that holds a repeated group is itself repeated, as in `(?:(?:ab)*c)+`.
pub(super) fn repeats_a_repetition(pattern: &[u32], nested: bool) -> bool {
    // For each group that is open, and first for the pattern, whether it holds a repeated group.
    let mut open = vec![false];
    // For the group that ended just now, whether it holds one.
    let mut ended = None;
    for (kind, token) in tokens(pattern, nested) {
        let operator = (kind == Kind::Char).then(|| u8::try_from(token[0]).ok()).flatten();
        let quantifier = kind == Kind::Bounds || matches!(operator, Some(b'*' | b'+' | b'?'));
        if let (true, Some(holds)) = (quantifier, ended) {
            if holds && operator != Some(b'?') {
                return true;
            }
            open.pop();
            open.push(true);
        }
        ended = None;
        if kind == Kind::Open {
            open.push(false);
        } else if operator == Some(b')') && open.len() > 1 {
            ended = open.pop();
            if ended == Some(true) {
                open.pop();
                open.push(true);
            }
        } else if nested && kind == Kind::Class {
            // One that may match several characters.
            ended = Some(false);
        }
    }
    false
}
