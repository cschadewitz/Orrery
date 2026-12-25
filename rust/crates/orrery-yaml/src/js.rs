//! The few JavaScript rules this crate needs that `orrery_js` does not have.

/// `str.length` of UTF-8 bytes. Never panics when the slice starts or ends inside a character.
pub(crate) fn utf16_len_bytes(bytes: &[u8]) -> usize {
    // A continuation byte adds nothing, and the first of four adds two. The counts of a part fit in
    // a byte, which lets the compiler take many at once: this runs over a whole line for each error.
    bytes
        .chunks(127)
        .map(|part| {
            let units = part
                .iter()
                .fold(0u8, |sum, b| sum + u8::from(b & 0xc0 != 0x80) + u8::from(*b >= 0xf0));
            usize::from(units)
        })
        .sum()
}

/// Where `^` and `$` match under the `m` flag, and what `.` does not match.
pub(crate) fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// `number.toExponential()`.
pub(crate) fn to_exponential(n: f64) -> String {
    let s = format!("{:e}", if n == 0.0 { 0.0 } else { n });
    match s.split_once('e') {
        Some((digits, exp)) if !exp.starts_with('-') => format!("{digits}e+{exp}"),
        _ => s,
    }
}

/// `number.toString(radix)` of a whole number, for the radixes 2, 8 and 16.
pub(crate) fn integer_to_radix(n: f64, radix: u32) -> String {
    let negative = n < 0.0;
    let n = n.abs();
    let digits = if n < 340_282_366_920_938_463_463_374_607_431_768_211_456.0 {
        let whole = n as u128;
        match radix {
            2 => format!("{whole:b}"),
            8 => format!("{whole:o}"),
            _ => format!("{whole:x}"),
        }
    } else {
        // A number this large is a 53-bit mantissa and a power of two.
        let bits = n.to_bits();
        let exponent = ((bits >> 52) & 0x7ff) as usize - 1075;
        let mantissa = (bits & 0xf_ffff_ffff_ffff) | 0x10_0000_0000_0000;
        let mut binary = format!("{mantissa:b}");
        binary.push_str(&"0".repeat(exponent));
        let width = match radix {
            2 => 1,
            8 => 3,
            _ => 4,
        };
        let pad = (width - binary.len() % width) % width;
        let binary = "0".repeat(pad) + &binary;
        let grouped: String = binary
            .as_bytes()
            .chunks(width)
            .map(|chunk| {
                let digit = chunk.iter().fold(0u32, |acc, b| acc * 2 + u32::from(b - b'0'));
                char::from_digit(digit, 16).unwrap_or('0')
            })
            .collect();
        grouped.trim_start_matches('0').to_owned()
    };
    if negative { format!("-{digits}") } else { digits }
}

/// `date.toISOString()` for a time value in milliseconds; `None` when the date is invalid.
pub(crate) fn iso_string(ms: f64) -> Option<String> {
    (ms.is_finite() && ms.abs() <= 8.64e15).then(|| orrery_js::date::to_iso_string(ms as i64))
}

/// `String(date)` as in the UTC time zone. Only the text of a date that is a map's key, which only a
/// `%YAML 1.1` document can have.
pub(crate) fn date_string(ms: f64) -> String {
    let Some(iso) = iso_string(ms) else {
        return "Invalid Date".to_owned();
    };
    let day = (ms / 86_400_000.0).floor() as i64;
    let weekday = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][day.rem_euclid(7) as usize];
    const MONTHS: &str = "JanFebMarAprMayJunJulAugSepOctNovDec";
    let (date, time) = iso.split_once('T').unwrap_or_default();
    let mut parts = date.rsplitn(3, '-');
    let (day, month) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
    let year: i64 = parts.next().and_then(|year| year.parse().ok()).unwrap_or_default();
    let month = month.parse::<usize>().unwrap_or(1) * 3;
    let month = MONTHS.get(month - 3..month).unwrap_or_default();
    let sign = if year < 0 { "-" } else { "" };
    let time = time.get(..8).unwrap_or_default();
    format!(
        "{weekday} {month} {day} {sign}{:04} {time} GMT+0000 (Coordinated Universal Time)",
        year.abs()
    )
}

/// `Date.UTC(year, month - 1, day, ...)`, whose parts may run past their usual range.
pub(crate) fn date_utc(year: f64, month: f64, day: f64, hour: f64, minute: f64, second: f64, ms: f64) -> f64 {
    // Two-digit years count from 1900.
    let year = if (0.0..=99.0).contains(&year) {
        1900.0 + year
    } else {
        year
    };
    let months = month - 1.0;
    let y = year + (months / 12.0).floor();
    let m = months.rem_euclid(12.0) as i64 + 1;
    let y = y as i64;
    let adjusted = if m <= 2 { y - 1 } else { y };
    let era = adjusted.div_euclid(400);
    let yoe = adjusted.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = (era * 146_097 + doe - 719_468) as f64 + (day - 1.0);
    let time = days * 86_400_000.0 + hour * 3_600_000.0 + minute * 60_000.0 + second.trunc() * 1000.0 + ms;
    if time.abs() > 8.64e15 { f64::NAN } else { time }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_written_as_javascript_does() {
        assert_eq!(to_exponential(150_000.0), "1.5e+5");
        assert_eq!(to_exponential(-0.0), "0e+0");
        assert_eq!(to_exponential(0.00015), "1.5e-4");
        assert_eq!(integer_to_radix(255.0, 16), "ff");
        assert_eq!(integer_to_radix(-5.0, 2), "-101");
        assert_eq!(integer_to_radix(2f64.powi(200), 8), format!("4{}", "0".repeat(66)));
    }

    #[test]
    fn dates_round_trip() {
        let ms = date_utc(2026.0, 12.0, 25.0, 4.0, 5.0, 6.0, 7.0);
        assert_eq!(iso_string(ms).as_deref(), Some("2026-12-25T04:05:06.007Z"));
        assert_eq!(
            iso_string(date_utc(2026.0, 13.0, 1.0, 0.0, 0.0, 0.0, 0.0)).as_deref(),
            Some("2027-01-01T00:00:00.000Z")
        );
        assert_eq!(iso_string(0.0).as_deref(), Some("1970-01-01T00:00:00.000Z"));
        assert_eq!(iso_string(f64::NAN), None);
        assert_eq!(
            date_string(ms),
            "Fri Dec 25 2026 04:05:06 GMT+0000 (Coordinated Universal Time)"
        );
        assert_eq!(
            date_string(-1.0),
            "Wed Dec 31 1969 23:59:59 GMT+0000 (Coordinated Universal Time)"
        );
        assert_eq!(date_string(f64::NAN), "Invalid Date");
    }
}
