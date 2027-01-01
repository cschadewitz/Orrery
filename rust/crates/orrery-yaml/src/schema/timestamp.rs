//! Base-60 numbers and dates (`schema/yaml-1.1/timestamp.js`).

use super::scalar::{ScalarView, stringify_number};
use crate::js;
use orrery_js::number;

/// `^[-+]?[0-9][0-9_]*(?::[0-5]?[0-9])+$`, and with a fraction `\.[0-9_]*` before the end.
pub(super) fn is_sexagesimal(s: &str, fraction: bool) -> bool {
    let s = s.strip_prefix(['-', '+']).unwrap_or(s);
    let s = match (fraction, s.split_once('.')) {
        (true, Some((whole, rest))) if rest.bytes().all(|b| b.is_ascii_digit() || b == b'_') => whole,
        (false, None) => s,
        _ => return false,
    };
    let mut parts = s.split(':');
    let first = parts.next().unwrap_or("");
    let mut count = 0;
    first.starts_with(|c: char| c.is_ascii_digit())
        && first.bytes().all(|b| b.is_ascii_digit() || b == b'_')
        && parts.all(|part| {
            count += 1;
            matches!(part.as_bytes(), [b'0'..=b'9'] | [b'0'..=b'5', b'0'..=b'9'])
        })
        && count > 0
}

pub(super) fn parse_sexagesimal(s: &str) -> f64 {
    let parts = s.strip_prefix(['-', '+']).unwrap_or(s).replace('_', "");
    let n = parts
        .split(':')
        .fold(0.0, |acc, part| acc * 60.0 + number::from_string(part));
    if s.starts_with('-') { -n } else { n }
}

/// hhhh:mm:ss.sss
pub(super) fn stringify_sexagesimal(node: &ScalarView) -> String {
    let mut value = node.value.to_number();
    if !value.is_finite() {
        return stringify_number(node);
    }
    let sign = if value < 0.0 { "-" } else { "" };
    value = value.abs();
    let mut parts = vec![value % 60.0]; // seconds, including ms
    if value < 60.0 {
        parts.insert(0, 0.0); // at least one : is required
    } else {
        value = (value - parts[0]) / 60.0;
        parts.insert(0, value % 60.0); // minutes
        if value >= 60.0 {
            value = (value - parts[0]) / 60.0;
            parts.insert(0, value); // hours
        }
    }
    let text: Vec<String> = parts.iter().map(|n| format!("{:0>2}", number::to_string(*n))).collect();
    let text = text.join(":");
    // % 60 may introduce error
    let digits = text.len() - text.bytes().rev().take_while(u8::is_ascii_digit).count();
    let end = text[digits..].find("000000").map_or(text.len(), |at| digits + at);
    format!("{sign}{}", &text[..end])
}

struct Timestamp<'a> {
    numbers: [f64; 6],
    fraction: &'a str,
    zone: &'a str,
}

struct Scan<'a> {
    text: &'a str,
}

impl<'a> Scan<'a> {
    fn digits(&mut self, min: usize, max: usize) -> Option<&'a str> {
        let count = self.text.bytes().take(max).take_while(u8::is_ascii_digit).count();
        (count >= min).then(|| self.take(count))
    }

    fn take(&mut self, count: usize) -> &'a str {
        let (taken, rest) = self.text.split_at(count);
        self.text = rest;
        taken
    }

    fn literal(&mut self, c: char) -> Option<()> {
        self.text = self.text.strip_prefix(c)?;
        Some(())
    }

    fn blanks(&mut self) -> usize {
        let count = self.text.bytes().take_while(|b| matches!(b, b' ' | b'\t')).count();
        self.take(count).len()
    }
}

/// The `test` pattern of the tag: a date, and after it a time and a zone that may be left out.
fn scan_timestamp(text: &str) -> Option<Timestamp<'_>> {
    let mut scan = Scan { text };
    let mut numbers = [0.0; 6];
    let mut read = |at: usize, digits: &str| numbers[at] = number::from_string(digits);
    read(0, scan.digits(4, 4)?);
    scan.literal('-')?;
    read(1, scan.digits(1, 2)?);
    scan.literal('-')?;
    read(2, scan.digits(1, 2)?);
    if scan.text.is_empty() {
        return Some(Timestamp {
            numbers,
            fraction: "",
            zone: "",
        });
    }
    if scan.literal('t').or_else(|| scan.literal('T')).is_none() && scan.blanks() == 0 {
        return None;
    }
    read(3, scan.digits(1, 2)?);
    scan.literal(':')?;
    read(4, scan.digits(1, 2)?);
    scan.literal(':')?;
    let second = scan.text;
    scan.digits(1, 2)?;
    let mut fraction = "";
    if scan.text.starts_with('.') {
        let count = scan.text.bytes().skip(1).take_while(u8::is_ascii_digit).count();
        if count == 0 {
            return None;
        }
        fraction = scan.take(count + 1);
    }
    read(5, &second[..second.len() - scan.text.len()]);
    if scan.text.is_empty() {
        return Some(Timestamp {
            numbers,
            fraction,
            zone: "",
        });
    }
    scan.blanks();
    let zone = scan.text;
    let is_zone = zone == "Z" || {
        let (hours, minutes) = zone
            .split_once(':')
            .map_or((zone, None), |(hours, minutes)| (hours, Some(minutes)));
        matches!(
            hours.as_bytes(),
            [b'-' | b'+', b'0'..=b'9'] | [b'-' | b'+', b'0'..=b'2', b'0'..=b'9']
        ) && minutes.is_none_or(|minutes| matches!(minutes.as_bytes(), [b'0'..=b'9', b'0'..=b'9']))
    };
    is_zone.then_some(Timestamp {
        numbers,
        fraction,
        zone,
    })
}

pub(super) fn is_timestamp(s: &str) -> bool {
    scan_timestamp(s).is_some()
}

pub(super) fn parse_timestamp(s: &str) -> Result<f64, &'static str> {
    let stamp = scan_timestamp(s).ok_or("!!timestamp expects a date, starting with yyyy-mm-dd")?;
    let [year, month, day, hour, minute, second] = stamp.numbers;
    let millisecond = if stamp.fraction.is_empty() {
        0.0
    } else {
        number::from_string(&format!("{}00", stamp.fraction)[1..4])
    };
    let mut date = js::date_utc(year, month, day, hour, minute, second, millisecond);
    if !stamp.zone.is_empty() && stamp.zone != "Z" {
        let mut offset = parse_sexagesimal(stamp.zone);
        if offset.abs() < 30.0 {
            offset *= 60.0;
        }
        date -= 60_000.0 * offset;
    }
    Ok(date)
}
