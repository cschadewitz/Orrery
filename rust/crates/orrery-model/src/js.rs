//! Stand-ins for orrery-js and the generated schema runtime until SCHEMA hands them over.

/// JavaScript's WhiteSpace and LineTerminator: what `\s` matches and `trim` removes.
pub fn is_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

pub fn trim(s: &str) -> &str {
    s.trim_matches(is_space)
}

/// `string.length`: UTF-16 units.
pub fn len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

/// `new RegExp(pattern).test(text)`, or `None` when the pattern is not a regular expression.
pub fn regexp_test(pattern: &str, text: &str) -> Option<bool> {
    let re = regress::Regex::new(pattern).ok()?;
    Some(re.find(text).is_some())
}

/// `Date.parse` for the forms Orrery writes: milliseconds since the epoch, or `None` for NaN.
pub fn date_parse(text: &str) -> Option<i64> {
    let digits = |s: &str| (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse::<i64>().ok())?;
    let (date, time) = match text.split_once(['T', ' ']) {
        Some((d, t)) => (d, Some(t)),
        None => (text, None),
    };
    let mut parts = date.split('-');
    let (y, m, d) = (
        digits(parts.next()?)?,
        digits(parts.next().unwrap_or("1"))?,
        digits(parts.next().unwrap_or("1"))?,
    );
    if parts.next().is_some() || date.len() < 4 || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let (y2, m2) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = y2.div_euclid(400);
    let yoe = y2.rem_euclid(400);
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + (153 * m2 + 2) / 5 + d - 1;
    let days = era * 146_097 + doe - 719_468;
    let mut ms = days * 86_400_000;
    if let Some(time) = time {
        let (clock, offset) = if let Some(c) = time.strip_suffix('Z') {
            (c, 0)
        } else if let Some(at) = time.rfind(['+', '-']) {
            let (h, min) = time[at + 1..].split_once(':')?;
            let sign = if time[at..].starts_with('-') { -1 } else { 1 };
            (&time[..at], sign * (digits(h)? * 60 + digits(min)?))
        } else {
            (time, 0)
        };
        let mut c = clock.split(':');
        let (h, min, s) = (digits(c.next()?)?, digits(c.next()?)?, c.next().unwrap_or("0"));
        let (s, frac) = s.split_once('.').unwrap_or((s, "0"));
        let s = digits(s)?;
        digits(frac)?;
        let milli = digits(&format!("{frac:0<3}")[..3])?;
        if h > 24 || min > 59 || s > 59 {
            return None;
        }
        ms += ((h * 60 + min - offset) * 60 + s) * 1000 + milli;
    }
    Some(ms)
}

/// The issues a `superRefine` body adds.
#[derive(Debug, Default)]
pub struct RefineCtx {
    pub issues: Vec<(Vec<String>, String)>,
}

impl RefineCtx {
    pub fn add_issue(&mut self, path: &[&str], message: impl Into<String>) {
        self.issues
            .push((path.iter().map(|p| (*p).to_owned()).collect(), message.into()));
    }
}
