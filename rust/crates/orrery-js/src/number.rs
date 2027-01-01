//! `Number`, `String(number)` and `Math`.

/// `Number.MAX_SAFE_INTEGER`.
pub const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// `Number.MIN_SAFE_INTEGER`.
pub const MIN_SAFE_INTEGER: i64 = -MAX_SAFE_INTEGER;

/// `String(value)`.
pub fn to_string(value: f64) -> String {
    ryu_js::Buffer::new().format(value).to_owned()
}

/// `Number.isInteger(value)`.
pub fn is_integer(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0
}

/// `Number.isSafeInteger(value)`.
pub fn is_safe_integer(value: f64) -> bool {
    is_integer(value) && value.abs() <= MAX_SAFE_INTEGER as f64
}

/// `Math.round(value)`: a half rounds towards positive infinity.
pub fn round(value: f64) -> f64 {
    let floor = value.floor();
    if value - floor >= 0.5 { floor + 1.0 } else { floor }
}

/// `Number(text)`.
pub fn from_string(text: &str) -> f64 {
    let text = crate::string::trim(text);
    if text.is_empty() {
        return 0.0;
    }
    if let Some((radix, digits)) = match text.as_bytes() {
        [b'0', b'x' | b'X', ..] => Some((16, &text[2..])),
        [b'0', b'o' | b'O', ..] => Some((8, &text[2..])),
        [b'0', b'b' | b'B', ..] => Some((2, &text[2..])),
        _ => None,
    } {
        if digits.is_empty() || !digits.chars().all(|digit| digit.is_digit(radix)) {
            return f64::NAN;
        }
        return digits_to_number(digits, radix);
    }
    if decimal_prefix(text) == text.len() {
        decimal(text)
    } else {
        f64::NAN
    }
}

/// `parseFloat(text)`.
pub fn parse_float(text: &str) -> f64 {
    let text = crate::string::trim_start(text);
    match decimal_prefix(text) {
        0 => f64::NAN,
        end => decimal(&text[..end]),
    }
}

/// `parseInt(text, radix)`.
pub fn parse_int(text: &str, radix: u32) -> f64 {
    let text = crate::string::trim_start(text);
    let (negative, text) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let (radix, text) = match text.as_bytes() {
        [b'0', b'x' | b'X', ..] if radix == 16 => (16, &text[2..]),
        _ => (radix, text),
    };
    let end = text.find(|digit: char| !digit.is_digit(radix)).unwrap_or(text.len());
    if end == 0 {
        return f64::NAN;
    }
    let value = digits_to_number(&text[..end], radix);
    if negative { -value } else { value }
}

fn digits_to_number(digits: &str, radix: u32) -> f64 {
    if radix == 10 {
        return digits.parse().unwrap_or(f64::NAN);
    }
    // Exact for the powers of two: 120 bits are kept, and one more bit says whether any was lost.
    let (mut value, mut dropped, mut lost) = (0_u128, 0_i32, false);
    for digit in digits.chars().filter_map(|digit| digit.to_digit(radix)) {
        if value >> 115 == 0 {
            value = value * u128::from(radix) + u128::from(digit);
        } else {
            dropped += 1;
            lost |= digit != 0;
        }
    }
    (value | u128::from(lost)) as f64 * f64::from(radix).powi(dropped)
}

fn decimal(text: &str) -> f64 {
    match text.trim_start_matches(['+', '-']) {
        "Infinity" if text.starts_with('-') => f64::NEG_INFINITY,
        "Infinity" => f64::INFINITY,
        _ => text.parse().unwrap_or(f64::NAN),
    }
}

/// How much of the start of `text` is a decimal literal.
fn decimal_prefix(text: &str) -> usize {
    let bytes = text.as_bytes();
    let digits = |mut at: usize| {
        while matches!(bytes.get(at), Some(b'0'..=b'9')) {
            at += 1;
        }
        at
    };
    let start = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    if text[start..].starts_with("Infinity") {
        return start + "Infinity".len();
    }
    let whole = digits(start);
    let mut end = whole;
    if bytes.get(whole) == Some(&b'.') {
        end = digits(whole + 1);
        if whole == start && end == whole + 1 {
            return 0;
        }
    } else if whole == start {
        return 0;
    }
    if let Some(b'e' | b'E') = bytes.get(end) {
        let sign = end + 1 + usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
        let exponent = digits(sign);
        if exponent > sign {
            end = exponent;
        }
    }
    end
}

/// `value.toFixed(digits)`: rounds the exact binary value, a half away from zero.
pub fn to_fixed(value: f64, digits: usize) -> String {
    if !value.is_finite() || value.abs() >= 1e21 {
        return to_string(value);
    }
    // Every double's expansion ends within 1,074 places, so this is exact.
    let exact = format!("{:.1074}", value.abs());
    let point = exact.find('.').unwrap_or(exact.len());
    let kept = if digits == 0 { point } else { point + 1 + digits };
    let up = exact.as_bytes()[if digits == 0 { point + 1 } else { kept }] >= b'5';
    let mut out: Vec<u8> = exact.as_bytes()[..kept].to_vec();
    if up {
        let mut at = out.len();
        loop {
            if at == 0 {
                out.insert(0, b'1');
                break;
            }
            at -= 1;
            match out[at] {
                b'.' => {}
                b'9' => out[at] = b'0',
                _ => {
                    out[at] += 1;
                    break;
                }
            }
        }
    }
    let text = String::from_utf8(out).unwrap_or_default();
    if value < 0.0 { format!("-{text}") } else { text }
}
