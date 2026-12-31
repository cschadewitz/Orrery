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

fn hex(element: u32) -> Option<u32> {
    char::from_u32(element)?.to_digit(16)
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
        if digits.is_some_and(|digits| digits.iter().all(|digit| hex(*digit).is_some())) {
            1 + count
        } else {
            1
        }
    };
    let letter = |element: &u32| u8::try_from(*element).is_ok_and(|byte| byte.is_ascii_alphabetic());
    match after.first().map(|first| u8::try_from(*first)) {
        Some(Ok(b'x')) => hex(2),
        Some(Ok(b'u')) => hex(4),
        Some(Ok(b'c')) if after.get(1).is_some_and(letter) => 2,
        Some(Ok(b'k')) => named(&after[1..]).map_or(1, |length| 1 + length),
        _ => 1,
    }
}

/// How long `<name>` is, if that is what comes. No name holds a `<`: a pattern that begins many and ends none is
/// so read once, and not once for each.
fn named(after: &[u32]) -> Option<usize> {
    let [angle, name @ ..] = after else {
        return None;
    };
    let end = name
        .iter()
        .position(|element| is(*element, b'<') || is(*element, b'>'))?;
    (is(*angle, b'<') && is(name[end], b'>')).then_some(end + 2)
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

/// As many groups as V8 keeps the text of.
const CAPTURES: usize = 32_767;

pub(super) fn has_too_many_captures(pattern: &[u32], nested: bool) -> bool {
    if pattern.len() <= CAPTURES {
        return false;
    }
    let tokens = tokens(pattern, nested);
    let captures = tokens
        .iter()
        .filter(|token| matches!(token, (Kind::Open, [_])) || named_group(token).is_some());
    captures.count() > CAPTURES
}

/// As many alternatives as the engine is given side by side.
const SIDE_BY_SIDE: usize = 64;

/// The pattern with long lists of alternatives cut into halves of halves, `(?:a|b)|(?:c|d)`, which finds the same in
/// the same order. The engine keeps each alternative within the one before and walks them by calling itself, so that
/// a list of some ten thousands would use up the stack.
pub(super) fn halved(pattern: Vec<u32>, nested: bool) -> Vec<u32> {
    if pattern.iter().filter(|element| is(**element, b'|')).count() < SIDE_BY_SIDE {
        return pattern;
    }
    let bar = |(kind, token): &Token<'_>| *kind == Kind::Char && is(token[0], b'|');
    let tokens = tokens(&pattern, nested);
    // The alternatives of each group that is still open, and what of the last one was read.
    let mut open: Vec<(Vec<Vec<u32>>, Vec<u32>)> = vec![Default::default()];
    for token in &tokens {
        let Some((alternatives, last)) = open.last_mut() else {
            return pattern;
        };
        match token {
            token if bar(token) => alternatives.push(std::mem::take(last)),
            (Kind::Open, opening) => {
                last.extend(*opening);
                open.push(Default::default());
            }
            (Kind::Char, [end]) if is(*end, b')') => {
                let Some((group, (_, around))) = open.pop().zip(open.last_mut()) else {
                    return pattern;
                };
                joined_up(group, around);
                around.push(*end);
            }
            (_, token) => last.extend(*token),
        }
    }
    let mut out = Vec::with_capacity(pattern.len());
    match open.pop() {
        Some(whole) if open.is_empty() => joined_up(whole, &mut out),
        // A group is not closed, which the engine says better.
        _ => return pattern,
    }
    out
}

fn joined_up((mut alternatives, last): (Vec<Vec<u32>>, Vec<u32>), out: &mut Vec<u32>) {
    fn write(alternatives: &[Vec<u32>], out: &mut Vec<u32>) {
        let bar = u32::from(b'|');
        if alternatives.len() <= SIDE_BY_SIDE {
            for (index, alternative) in alternatives.iter().enumerate() {
                if index > 0 {
                    out.push(bar);
                }
                out.extend(alternative);
            }
            return;
        }
        let (left, right) = alternatives.split_at(alternatives.len() / 2);
        out.extend(b"(?:".map(u32::from));
        write(left, out);
        out.extend(b")|(?:".map(u32::from));
        write(right, out);
        out.push(u32::from(b')'));
    }
    alternatives.push(last);
    write(&alternatives, out);
}

/// Where the name begins in `(?<name>`, the opening of a group that has one.
fn named_group(token: &Token<'_>) -> Option<usize> {
    match token {
        (Kind::Open, [_, question, angle, next, ..])
            if is(*question, b'?') && is(*angle, b'<') && !is(*next, b'=') && !is(*next, b'!') =>
        {
            Some(3)
        }
        _ => None,
    }
}

/// Whether a class holds `\k` in a pattern that names a group, where it can only be the start of a reference
/// to one: JavaScript refuses that, and the engine takes it for a `k`.
pub(super) fn refers_in_a_class(pattern: &[u32]) -> bool {
    let tokens = tokens(pattern, false);
    let refers = |class: &[u32]| {
        let mut escaped = false;
        class.iter().any(|element| {
            let refers = escaped && is(*element, b'k');
            escaped = !escaped && is(*element, b'\\');
            refers
        })
    };
    tokens.iter().any(|token| named_group(token).is_some())
        && tokens.iter().any(|(kind, token)| *kind == Kind::Class && refers(token))
}

/// The unit that `ud83d`, the rest of an escape, stands for.
pub(super) fn unit(escape: &[u32]) -> Option<u32> {
    let [u, digits @ ..] = escape.get(..5)? else {
        return None;
    };
    let value = |value: u32, digit: &u32| Some(value * 16 + hex(*digit)?);
    if is(*u, b'u') {
        digits.iter().try_fold(0, value)
    } else {
        None
    }
}

/// The character that two halves make.
fn joined(first: u32, second: u32) -> Option<u32> {
    let halves = (0xd800..0xdc00).contains(&first) && (0xdc00..0xe000).contains(&second);
    halves.then(|| 0x1_0000 + ((first - 0xd800) << 10) + (second - 0xdc00))
}

/// The character that the rest of an escape stands for in a name, and how long that rest is.
fn escaped(after: &[u32]) -> Option<(u32, usize)> {
    if let Some(first) = unit(after) {
        let second = match after.get(5..) {
            Some([backslash, second @ ..]) if is(*backslash, b'\\') => unit(second),
            _ => None,
        };
        let both = second.and_then(|second| joined(first, second));
        return Some(both.map_or((first, 5), |both| (both, 11)));
    }
    let [u, brace, digits @ ..] = after else {
        return None;
    };
    let end = digits.iter().position(|element| is(*element, b'}'))?;
    let value = |value: u32, digit: &u32| value.checked_mul(16)?.checked_add(hex(*digit)?);
    let point = digits[..end].iter().try_fold(0, value)?;
    (is(*u, b'u') && is(*brace, b'{') && end > 0 && point <= 0x10_ffff).then_some((point, end + 3))
}

/// A name, up to its `>`, in plain characters. What no name can hold is a space, which the engine refuses.
fn plain(name: &[u32]) -> Vec<u32> {
    let refused = u32::from(b' ');
    let mut points = Vec::with_capacity(name.len());
    let mut rest = name;
    while let [first, after @ ..] = rest {
        let (point, length) = if is(*first, b'\\') {
            escaped(after).unwrap_or((refused, 0))
        } else {
            let both = after.first().and_then(|second| joined(*first, *second));
            both.map_or((*first, 0), |both| (both, 1))
        };
        let holds = u8::try_from(point).map_or(true, |byte| {
            !byte.is_ascii() || byte.is_ascii_alphanumeric() || matches!(byte, b'$' | b'_')
        });
        points.push(if holds { point } else { refused });
        rest = after.get(length..).unwrap_or_default();
    }
    points
}

/// The pattern with the names of its groups in plain characters. Whatever the flags, JavaScript reads a name
/// in code points, with `\u{61}` and the escapes of two halves; the engine reads it as it reads the pattern,
/// and takes an escaped `>` for the end of the name.
pub(super) fn plainly_named(pattern: Vec<u32>, nested: bool) -> Vec<u32> {
    let tokens = tokens(&pattern, nested);
    if !tokens.iter().any(|token| named_group(token).is_some()) {
        return pattern;
    }
    let mut out = Vec::with_capacity(pattern.len());
    for token in &tokens {
        let reference = match token {
            (Kind::Escape, [_, k, _, ..]) if is(*k, b'k') => Some(3),
            _ => None,
        };
        let Some(start) = named_group(token).or(reference) else {
            out.extend(token.1);
            continue;
        };
        let (opening, name) = token.1.split_at(start);
        out.extend(opening);
        if let [name @ .., end] = name {
            out.extend(plain(name));
            out.push(*end);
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
