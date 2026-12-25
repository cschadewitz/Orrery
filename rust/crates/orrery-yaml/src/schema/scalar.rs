//! Reading and writing the values that are not collections (`schema/core`, `schema/yaml-1.1`,
//! `stringify/stringifyNumber.js`).

use super::timestamp::{is_sexagesimal, is_timestamp, parse_sexagesimal, parse_timestamp, stringify_sexagesimal};
use super::{FLOAT, TagKind};
use crate::error::Error;
use crate::js;
use crate::nodes::{Format, Node, ScalarData, ScalarType};
use crate::value::Value;
use orrery_js::number;

use TagKind as T;

fn digits(b: u8) -> bool {
    b.is_ascii_digit()
}

fn digits_(b: u8) -> bool {
    b.is_ascii_digit() || b == b'_'
}

fn unsigned(s: &str) -> &[u8] {
    s.strip_prefix(['-', '+']).unwrap_or(s).as_bytes()
}

/// Splits off the longest start whose bytes all pass.
fn take(bytes: &[u8], pass: fn(u8) -> bool) -> (&[u8], &[u8]) {
    let end = bytes.iter().position(|b| !pass(*b)).unwrap_or(bytes.len());
    bytes.split_at(end)
}

/// `[0-9][0-9_]*`
fn take_number_11(bytes: &[u8]) -> (&[u8], &[u8]) {
    if bytes.first().is_some_and(u8::is_ascii_digit) {
        take(bytes, digits_)
    } else {
        (&[], bytes)
    }
}

fn has_radix_digits(rest: Option<&[u8]>, pass: fn(u8) -> bool) -> bool {
    rest.is_some_and(|rest| !rest.is_empty() && rest.iter().all(|b| pass(*b)))
}

/// `[eE][-+]?[0-9]+$`
fn is_exponent(bytes: &[u8]) -> bool {
    let [b'e' | b'E', rest @ ..] = bytes else { return false };
    let rest = rest
        .strip_prefix(b"-")
        .or_else(|| rest.strip_prefix(b"+"))
        .unwrap_or(rest);
    !rest.is_empty() && rest.iter().all(u8::is_ascii_digit)
}

impl TagKind {
    /// The tag's `test` pattern.
    pub(super) fn test(self, s: &str) -> bool {
        match self {
            T::Map | T::Seq | T::Str | T::Binary | T::Omap | T::Pairs | T::Set => false,
            T::Null => matches!(s, "" | "~" | "null" | "Null" | "NULL"),
            T::Bool => matches!(s, "true" | "True" | "TRUE" | "false" | "False" | "FALSE"),
            T::True11 => matches!(
                s,
                "Y" | "y" | "yes" | "Yes" | "YES" | "true" | "True" | "TRUE" | "on" | "On" | "ON"
            ),
            T::False11 => matches!(
                s,
                "N" | "n" | "no" | "No" | "NO" | "false" | "False" | "FALSE" | "off" | "Off" | "OFF"
            ),
            T::IntOct => has_radix_digits(s.as_bytes().strip_prefix(b"0o"), |b| matches!(b, b'0'..=b'7')),
            T::Int => has_radix_digits(Some(unsigned(s)), digits),
            T::IntHex => has_radix_digits(s.as_bytes().strip_prefix(b"0x"), |b| b.is_ascii_hexdigit()),
            T::IntBin11 => has_radix_digits(unsigned(s).strip_prefix(b"0b"), |b| matches!(b, b'0' | b'1' | b'_')),
            T::IntOct11 => has_radix_digits(unsigned(s).strip_prefix(b"0"), |b| matches!(b, b'0'..=b'7' | b'_')),
            T::Int11 => {
                let (whole, rest) = take_number_11(unsigned(s));
                !whole.is_empty() && rest.is_empty()
            }
            T::IntHex11 => has_radix_digits(unsigned(s).strip_prefix(b"0x"), |b| b.is_ascii_hexdigit() || b == b'_'),
            T::FloatNan => matches!(s, ".nan" | ".NaN" | ".NAN") || matches!(unsigned(s), b".inf" | b".Inf" | b".INF"),
            T::FloatExp => {
                let (whole, rest) = take(unsigned(s), digits);
                let (fraction, rest) = match rest {
                    [b'.', rest @ ..] => take(rest, digits),
                    _ => (&[][..], rest),
                };
                (!whole.is_empty() || !fraction.is_empty()) && is_exponent(rest)
            }
            T::Float => {
                let (whole, rest) = take(unsigned(s), digits);
                let [b'.', fraction @ ..] = rest else { return false };
                (!whole.is_empty() || !fraction.is_empty()) && fraction.iter().all(u8::is_ascii_digit)
            }
            T::FloatExp11 => {
                let (_, rest) = take_number_11(unsigned(s));
                let rest = match rest {
                    [b'.', rest @ ..] => take(rest, digits_).1,
                    _ => rest,
                };
                is_exponent(rest)
            }
            T::Float11 => {
                let (_, rest) = take_number_11(unsigned(s));
                matches!(rest, [b'.', fraction @ ..] if fraction.iter().all(|b| digits_(*b)))
            }
            T::Merge => s == "<<",
            T::IntTime => is_sexagesimal(s, false),
            T::FloatTime => is_sexagesimal(s, true),
            T::Timestamp => is_timestamp(s),
        }
    }

    /// The value of a scalar's text. `Err` is what the package's `resolve` throws.
    pub(crate) fn resolve(self, s: &str) -> Result<ScalarData, &'static str> {
        let without_underscores = || s.replace('_', "");
        let int = |from: usize, radix: u32| number::parse_int(&s[from.min(s.len())..], radix);
        let value = match self {
            T::Map | T::Seq | T::Omap | T::Pairs | T::Set | T::Str => Value::from(s),
            T::Null => Value::Null,
            T::Bool => Value::Bool(s.starts_with(['t', 'T'])),
            T::True11 => Value::Bool(true),
            T::False11 => Value::Bool(false),
            T::IntOct => int(2, 8).into(),
            T::Int => int(0, 10).into(),
            T::IntHex => int(2, 16).into(),
            T::IntBin11 => resolve_int_11(s, 2, 2).into(),
            T::IntOct11 => resolve_int_11(s, 1, 8).into(),
            T::Int11 => resolve_int_11(s, 0, 10).into(),
            T::IntHex11 => resolve_int_11(s, 2, 16).into(),
            T::FloatNan => {
                let number = match s.as_bytes() {
                    [.., b'n' | b'N'] => f64::NAN,
                    [b'-', ..] => f64::NEG_INFINITY,
                    _ => f64::INFINITY,
                };
                number.into()
            }
            T::FloatExp => number::parse_float(s).into(),
            T::FloatExp11 => number::parse_float(&without_underscores()).into(),
            T::Float => {
                let min_fraction_digits = s.find('.').filter(|_| s.ends_with('0')).map(|dot| s.len() - dot - 1);
                let value = number::parse_float(s).into();
                return Ok(ScalarData {
                    value,
                    min_fraction_digits,
                    ..ScalarData::default()
                });
            }
            T::Float11 => {
                let text = without_underscores();
                let min_fraction_digits = text
                    .find('.')
                    .filter(|_| text.ends_with('0'))
                    .map(|dot| text.len() - dot - 1);
                let value = number::parse_float(&text).into();
                return Ok(ScalarData {
                    value,
                    min_fraction_digits,
                    ..ScalarData::default()
                });
            }
            T::Binary => Value::Bytes(orrery_js::buffer::from_base64(s)),
            T::Merge => {
                return Ok(ScalarData {
                    value: Value::MergeKey,
                    merges: true,
                    ..ScalarData::default()
                });
            }
            T::IntTime | T::FloatTime => parse_sexagesimal(s).into(),
            T::Timestamp => Value::Date(parse_timestamp(s)?),
        };
        Ok(ScalarData {
            value,
            ..ScalarData::default()
        })
    }
}

fn resolve_int_11(s: &str, offset: usize, radix: u32) -> f64 {
    let signed = usize::from(s.starts_with(['-', '+']));
    let n = number::parse_int(&s[(offset + signed).min(s.len())..].replace('_', ""), radix);
    if s.starts_with('-') { -n } else { n }
}

/// What the writers of scalars read of a node. A tag can put one of them on a collection, which has
/// no value.
#[derive(Clone, Debug)]
pub(crate) struct ScalarView {
    pub value: Value,
    pub style: Option<ScalarType>,
    pub source: Option<String>,
    pub format: Option<Format>,
    pub min_fraction_digits: Option<usize>,
    pub comment: Option<String>,
    pub tag: Option<String>,
}

impl ScalarView {
    pub fn of(node: &Node) -> Self {
        let (comment, tag) = node
            .meta()
            .map(|meta| (meta.comment.clone(), meta.tag.clone()))
            .unwrap_or_default();
        if let Node::Scalar(scalar) = node {
            let scalar = scalar.borrow();
            return Self {
                value: scalar.value.clone(),
                style: scalar.style,
                source: scalar.source.clone(),
                format: scalar.format,
                min_fraction_digits: scalar.min_fraction_digits,
                comment,
                tag,
            };
        }
        Self {
            value: Value::Undefined,
            style: None,
            source: None,
            format: None,
            min_fraction_digits: None,
            comment,
            tag,
        }
    }

    /// Text for a tag that writes neither a string nor bytes. Those two and the tags of collections
    /// have writers of their own.
    pub fn stringify(&self, kind: TagKind) -> Result<String, Error> {
        Ok(match kind {
            T::Map | T::Seq | T::Omap | T::Pairs | T::Set | T::Str | T::Binary => String::new(),
            T::Null => match &self.source {
                Some(source) if T::Null.test(source) => source.clone(),
                _ => "null".to_owned(),
            },
            T::Bool => match &self.source {
                Some(source) if T::Bool.test(source) && self.value == Value::Bool(source.starts_with(['t', 'T'])) => {
                    source.clone()
                }
                _ => self.value.is_truthy().to_string(),
            },
            T::True11 | T::False11 => {
                let value = self.value.is_truthy();
                match &self.source {
                    Some(source) if !source.is_empty() && (if value { T::True11 } else { T::False11 }).test(source) => {
                        source.clone()
                    }
                    _ => value.to_string(),
                }
            }
            T::Int | T::Int11 | T::FloatNan | T::Float | T::Float11 => stringify_number(self),
            T::IntOct => self.stringify_core_int(8, "0o"),
            T::IntHex => self.stringify_core_int(16, "0x"),
            T::IntBin11 => self.stringify_int_11(2, "0b"),
            T::IntOct11 => self.stringify_int_11(8, "0"),
            T::IntHex11 => self.stringify_int_11(16, "0x"),
            T::FloatExp | T::FloatExp11 => {
                let number = self.value.to_number();
                if number.is_finite() {
                    js::to_exponential(number)
                } else {
                    stringify_number(self)
                }
            }
            T::Merge => "<<".to_owned(),
            T::IntTime | T::FloatTime => stringify_sexagesimal(self),
            T::Timestamp => match &self.value {
                Value::Date(ms) => {
                    let text = js::iso_string(*ms).ok_or_else(|| Error::Range("Invalid time value".to_owned()))?;
                    match text.strip_suffix(".000Z") {
                        Some(text) => text.strip_suffix("T00:00:00").unwrap_or(text).to_owned(),
                        None => text,
                    }
                }
                value if value.is_nullish() => String::new(),
                _ => return Err(Error::Type("value?.toISOString is not a function".to_owned())),
            },
        })
    }

    fn whole_number(&self) -> Option<f64> {
        self.value.as_f64().filter(|n| number::is_integer(*n))
    }

    fn stringify_core_int(&self, radix: u32, prefix: &str) -> String {
        match self.whole_number() {
            Some(n) if n >= 0.0 => format!("{prefix}{}", js::integer_to_radix(n, radix)),
            _ => stringify_number(self),
        }
    }

    fn stringify_int_11(&self, radix: u32, prefix: &str) -> String {
        match self.whole_number() {
            Some(n) if n < 0.0 => format!("-{prefix}{}", js::integer_to_radix(-n, radix)),
            Some(n) => format!("{prefix}{}", js::integer_to_radix(n, radix)),
            None => stringify_number(self),
        }
    }
}

pub(super) fn stringify_number(node: &ScalarView) -> String {
    let num = node.value.to_number();
    if num.is_nan() {
        return ".nan".to_owned();
    }
    if num.is_infinite() {
        return if num < 0.0 { "-.inf" } else { ".inf" }.to_owned();
    }
    let mut n = match &node.value {
        Value::Number(n) if *n == 0.0 && n.is_sign_negative() => "-0".to_owned(),
        Value::Number(n) => number::to_string(*n),
        value => value
            .to_json()
            .map(|json| orrery_js::json::stringify(&json))
            .unwrap_or_default(),
    };
    if let Some(min_fraction_digits) = node.min_fraction_digits
        && node.format.is_none()
        && min_fraction_digits > 0
        && node.tag.as_deref().is_none_or(|tag| tag.is_empty() || tag == FLOAT)
        && n.strip_prefix('-')
            .unwrap_or(&n)
            .starts_with(|c: char| c.is_ascii_digit())
        && !n.contains('e')
    {
        let dot = n.find('.').unwrap_or_else(|| {
            n.push('.');
            n.len() - 1
        });
        let fraction_digits = n.len() - dot - 1;
        n.push_str(&"0".repeat(min_fraction_digits.saturating_sub(fraction_digits)));
    }
    n
}
