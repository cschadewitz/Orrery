//! Issues and the error that holds them, written as Zod writes them.

use std::borrow::Cow;
use std::fmt;

use indexmap::IndexMap;
use orrery_js::json::{self, Value};
use orrery_js::number;
use serde::ser::{Serialize, SerializeMap, Serializer};

/// One step of the way to a value: a property or an index.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Segment {
    Key(String),
    Index(usize),
}

impl Segment {
    pub fn as_key(&self) -> Option<&str> {
        match self {
            Self::Key(key) => Some(key),
            Self::Index(_) => None,
        }
    }
}

/// As `String(segment)` and `path.join(…)` write it.
impl fmt::Display for Segment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Key(key) => f.write_str(key),
            Self::Index(index) => write!(f, "{index}"),
        }
    }
}

impl Serialize for Segment {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Key(key) => serializer.serialize_str(key),
            Self::Index(index) => serializer.serialize_u64(*index as u64),
        }
    }
}

impl From<&str> for Segment {
    fn from(key: &str) -> Self {
        Self::Key(key.to_owned())
    }
}

impl From<&&str> for Segment {
    fn from(key: &&str) -> Self {
        Self::Key((*key).to_owned())
    }
}

impl From<String> for Segment {
    fn from(key: String) -> Self {
        Self::Key(key)
    }
}

impl From<&String> for Segment {
    fn from(key: &String) -> Self {
        Self::Key(key.clone())
    }
}

impl From<usize> for Segment {
    fn from(index: usize) -> Self {
        Self::Index(index)
    }
}

impl From<&Segment> for Segment {
    fn from(segment: &Segment) -> Self {
        segment.clone()
    }
}

/// A path of keys and indexes: `path!["rules", index, "match"]`.
#[macro_export]
macro_rules! path {
    ($($segment:expr),* $(,)?) => { [$($crate::Segment::from($segment)),*] };
}

/// What an issue says beside its path and message. The fields are in the order Zod writes them.
#[derive(Debug, Clone, PartialEq)]
pub enum Detail<Inner = Issue> {
    InvalidType {
        expected: &'static str,
        /// A discriminated union has the code before the type.
        code_first: bool,
        /// Only for a number that is not finite.
        received: Option<&'static str>,
        /// `safeint`, when the value is a number but not whole.
        format: Option<&'static str>,
    },
    /// A required property that is not there, though its schema accepts `undefined`.
    Missing,
    InvalidValue {
        values: Vec<Value>,
    },
    UnrecognizedKeys {
        keys: Vec<String>,
    },
    InvalidUnion {
        errors: Vec<Vec<Inner>>,
    },
    NoMatchingTag {
        tag: String,
        options: Vec<Value>,
    },
    InvalidKey {
        issues: Vec<Inner>,
    },
    Size {
        origin: &'static str,
        /// The wrong length of a tuple has the origin last.
        origin_last: bool,
        too_big: bool,
        limit: Value,
        inclusive: bool,
        exact: bool,
    },
    /// A whole number past what a double holds exactly.
    Unsafe {
        too_big: bool,
    },
    InvalidFormat {
        format: String,
        pattern: String,
    },
    InvalidUrl {
        note: Option<&'static str>,
        pattern: Option<String>,
    },
    /// A format that takes more than a pattern.
    InvalidText {
        format: &'static str,
    },
    /// More than one option of `z.xor`.
    SeveralOptions {
        matches: Vec<usize>,
    },
    NotMultiple {
        divisor: Value,
    },
    /// How many properties an object has.
    Properties {
        too_big: bool,
        limit: Value,
    },
    /// `refine`, `superRefine` and `z.custom`.
    Custom {
        /// The TypeScript gave the message before the path.
        message_first: bool,
        params: Option<Value>,
    },
}

/// Why a value does not fit its schema.
#[derive(Debug, Clone, PartialEq)]
pub struct Issue {
    pub detail: Detail,
    pub path: Vec<Segment>,
    pub message: String,
}

/// An issue while its schema runs.
#[derive(Debug, Clone)]
pub(crate) struct RawIssue {
    pub detail: Detail<RawIssue>,
    pub path: Vec<Segment>,
    /// The schema's own message. Zod's is written only when someone reads the issue.
    pub message: Option<String>,
    /// The type of the input, for Zod's message.
    pub received: Cow<'static, str>,
    /// Zod's `continue`: only `Some(true)` lets the checks after it run.
    pub go_on: Option<bool>,
}

impl RawIssue {
    pub fn new(detail: Detail<RawIssue>) -> Self {
        Self {
            detail,
            path: Vec::new(),
            message: None,
            received: Cow::Borrowed(""),
            go_on: None,
        }
    }

    pub fn custom(message: String) -> Self {
        Self {
            message: Some(message),
            ..Self::new(Detail::Custom {
                message_first: false,
                params: None,
            })
        }
    }

    pub fn finish(self) -> Issue {
        let all = |issues: Vec<RawIssue>| issues.into_iter().map(RawIssue::finish).collect::<Vec<_>>();
        let detail = match self.detail {
            Detail::InvalidUnion { errors } => Detail::InvalidUnion {
                errors: errors.into_iter().map(all).collect(),
            },
            Detail::InvalidKey { issues } => Detail::InvalidKey { issues: all(issues) },
            Detail::InvalidType {
                expected,
                code_first,
                received,
                format,
            } => Detail::InvalidType {
                expected,
                code_first,
                received,
                format,
            },
            Detail::Missing => Detail::Missing,
            Detail::InvalidValue { values } => Detail::InvalidValue { values },
            Detail::UnrecognizedKeys { keys } => Detail::UnrecognizedKeys { keys },
            Detail::NoMatchingTag { tag, options } => Detail::NoMatchingTag { tag, options },
            Detail::Size {
                origin,
                origin_last,
                too_big,
                limit,
                inclusive,
                exact,
            } => Detail::Size {
                origin,
                origin_last,
                too_big,
                limit,
                inclusive,
                exact,
            },
            Detail::Unsafe { too_big } => Detail::Unsafe { too_big },
            Detail::InvalidFormat { format, pattern } => Detail::InvalidFormat { format, pattern },
            Detail::InvalidUrl { note, pattern } => Detail::InvalidUrl { note, pattern },
            Detail::InvalidText { format } => Detail::InvalidText { format },
            Detail::SeveralOptions { matches } => Detail::SeveralOptions { matches },
            Detail::NotMultiple { divisor } => Detail::NotMultiple { divisor },
            Detail::Properties { too_big, limit } => Detail::Properties { too_big, limit },
            Detail::Custom { message_first, params } => Detail::Custom { message_first, params },
        };
        let message = self.message.unwrap_or_else(|| detail.message(&self.received));
        Issue {
            detail,
            path: self.path,
            message,
        }
    }
}

const MAX_SAFE: i64 = 9_007_199_254_740_991;
const UNSAFE_NOTE: &str = "Integers must be within the safe integer range.";

/// A value inside a message, as a template string writes it, but text in quotes.
fn primitive(value: &Value) -> String {
    match value {
        Value::String(text) => format!("\"{text}\""),
        other => plain(other),
    }
}

/// `String(value)`
pub(crate) fn plain(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(n) => number::to_string(n.as_f64().unwrap_or(f64::NAN)),
        Value::Array(items) => {
            let items = items
                .iter()
                .map(|item| if item.is_null() { String::new() } else { plain(item) });
            items.collect::<Vec<_>>().join(",")
        }
        Value::Object(_) => "[object Object]".to_owned(),
        other => other.to_string(),
    }
}

/// Zod's name for a string format.
fn format_name(format: &str) -> &str {
    match format {
        "email" => "email address",
        "url" => "URL",
        "uuid" => "UUID",
        "guid" => "GUID",
        "ulid" => "ULID",
        "xid" => "XID",
        "ksuid" => "KSUID",
        "datetime" => "ISO datetime",
        "date" => "ISO date",
        "time" => "ISO time",
        "duration" => "ISO duration",
        "ipv4" => "IPv4 address",
        "ipv6" => "IPv6 address",
        "mac" => "MAC address",
        "cidrv4" => "IPv4 range",
        "cidrv6" => "IPv6 range",
        "base64" => "base64-encoded string",
        "base64url" => "base64url-encoded string",
        "e164" => "E.164 number",
        "credit_card" => "credit card number",
        "iban" => "IBAN",
        "jwt" => "JWT",
        other => other,
    }
}

fn join(values: &[Value], separator: &str) -> String {
    values.iter().map(primitive).collect::<Vec<_>>().join(separator)
}

fn size(origin: &str, too_big: bool, limit: &str, inclusive: bool, exact: bool) -> String {
    let sign = match (exact, too_big, inclusive) {
        (true, ..) => "exactly ",
        (_, true, true) => "<=",
        (_, true, false) => "<",
        (_, false, true) => ">=",
        (_, false, false) => ">",
    };
    let start = if too_big { "Too big" } else { "Too small" };
    match origin {
        "string" => format!("{start}: expected string to have {sign}{limit} characters"),
        "array" => format!("{start}: expected array to have {sign}{limit} items"),
        _ => format!("{start}: expected {origin} to be {sign}{limit}"),
    }
}

impl<Inner> Detail<Inner> {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidType { .. } | Self::Missing => "invalid_type",
            Self::InvalidValue { .. } => "invalid_value",
            Self::UnrecognizedKeys { .. } => "unrecognized_keys",
            Self::InvalidUnion { .. } | Self::NoMatchingTag { .. } | Self::SeveralOptions { .. } => "invalid_union",
            Self::InvalidKey { .. } => "invalid_key",
            Self::Size { too_big: true, .. }
            | Self::Unsafe { too_big: true }
            | Self::Properties { too_big: true, .. } => "too_big",
            Self::Size { .. } | Self::Unsafe { .. } | Self::Properties { .. } => "too_small",
            Self::InvalidFormat { .. } | Self::InvalidUrl { .. } | Self::InvalidText { .. } => "invalid_format",
            Self::NotMultiple { .. } => "not_multiple_of",
            Self::Custom { .. } => "custom",
        }
    }

    /// The English message of Zod's own.
    fn message(&self, received: &str) -> String {
        match self {
            Self::InvalidType { expected, .. } => format!("Invalid input: expected {expected}, received {received}"),
            Self::Missing => "Invalid input: expected nonoptional, received undefined".to_owned(),
            Self::InvalidValue { values } => match values.as_slice() {
                [one] => format!("Invalid input: expected {}", primitive(one)),
                _ => format!("Invalid option: expected one of {}", join(values, "|")),
            },
            Self::UnrecognizedKeys { keys } => {
                let keys: Vec<_> = keys.iter().map(|key| format!("\"{key}\"")).collect();
                format!(
                    "Unrecognized key{}: {}",
                    if keys.len() > 1 { "s" } else { "" },
                    keys.join(", ")
                )
            }
            Self::NoMatchingTag { options, .. } if !options.is_empty() => {
                let options: Vec<_> = options.iter().map(|option| format!("'{}'", plain(option))).collect();
                format!("Invalid discriminator value. Expected {}", options.join(" | "))
            }
            Self::InvalidKey { .. } => "Invalid key in record".to_owned(),
            Self::Size {
                origin,
                too_big,
                limit,
                inclusive,
                exact,
                ..
            } => size(origin, *too_big, &plain(limit), *inclusive, *exact),
            Self::Unsafe { too_big } => {
                let limit = if *too_big { MAX_SAFE } else { -MAX_SAFE };
                size("int", *too_big, &limit.to_string(), true, false)
            }
            Self::InvalidFormat { format, pattern } => match format.as_str() {
                "regex" => format!("Invalid string: must match pattern {pattern}"),
                other => format!("Invalid {}", format_name(other)),
            },
            Self::InvalidText { format } => format!("Invalid {}", format_name(format)),
            Self::SeveralOptions { .. } => "Invalid input: more than one option matched".to_owned(),
            Self::NotMultiple { divisor } => format!("Invalid number: must be a multiple of {}", plain(divisor)),
            Self::Properties { too_big, limit } => {
                let (start, sign) = if *too_big {
                    ("Too big", "<=")
                } else {
                    ("Too small", ">=")
                };
                format!("{start}: expected object to have {sign}{} properties", plain(limit))
            }
            Self::InvalidUrl { .. } => "Invalid URL".to_owned(),
            Self::InvalidUnion { .. } | Self::NoMatchingTag { .. } | Self::Custom { .. } => "Invalid input".to_owned(),
        }
    }
}

impl Issue {
    pub fn code(&self) -> &'static str {
        self.detail.code()
    }

    /// `issue.path.join(".")`
    pub fn dotted(&self) -> String {
        self.path.iter().map(Segment::to_string).collect::<Vec<_>>().join(".")
    }
}

impl Serialize for Issue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        let code = self.code();
        let mut message_first = false;
        match &self.detail {
            Detail::InvalidType {
                expected,
                code_first,
                received,
                format,
            } => {
                if *code_first {
                    map.serialize_entry("code", code)?;
                }
                map.serialize_entry("expected", expected)?;
                if let Some(format) = format {
                    map.serialize_entry("format", format)?;
                }
                if !*code_first {
                    map.serialize_entry("code", code)?;
                }
                if let Some(received) = received {
                    map.serialize_entry("received", received)?;
                }
            }
            Detail::Missing => {
                map.serialize_entry("code", code)?;
                map.serialize_entry("expected", "nonoptional")?;
            }
            Detail::InvalidValue { values } => {
                map.serialize_entry("code", code)?;
                map.serialize_entry("values", values)?;
            }
            Detail::UnrecognizedKeys { keys } => {
                map.serialize_entry("code", code)?;
                map.serialize_entry("keys", keys)?;
            }
            Detail::InvalidUnion { errors } => {
                map.serialize_entry("code", code)?;
                map.serialize_entry("errors", errors)?;
            }
            Detail::NoMatchingTag { tag, options } => {
                map.serialize_entry("code", code)?;
                map.serialize_entry("errors", &[(); 0])?;
                map.serialize_entry("note", "No matching discriminator")?;
                map.serialize_entry("discriminator", tag)?;
                map.serialize_entry("options", options)?;
            }
            Detail::InvalidKey { issues } => {
                map.serialize_entry("code", code)?;
                map.serialize_entry("origin", "record")?;
                map.serialize_entry("issues", issues)?;
            }
            Detail::Size {
                origin,
                origin_last,
                too_big,
                limit,
                inclusive,
                exact,
            } => {
                if !*origin_last {
                    map.serialize_entry("origin", origin)?;
                }
                map.serialize_entry("code", code)?;
                map.serialize_entry(if *too_big { "maximum" } else { "minimum" }, limit)?;
                map.serialize_entry("inclusive", inclusive)?;
                if *origin_last {
                    map.serialize_entry("origin", origin)?;
                }
                if *exact {
                    map.serialize_entry("exact", &true)?;
                }
            }
            Detail::Unsafe { too_big } => {
                map.serialize_entry("code", code)?;
                if *too_big {
                    map.serialize_entry("maximum", &MAX_SAFE)?;
                } else {
                    map.serialize_entry("minimum", &-MAX_SAFE)?;
                }
                map.serialize_entry("note", UNSAFE_NOTE)?;
                map.serialize_entry("origin", "int")?;
                map.serialize_entry("inclusive", &true)?;
            }
            Detail::InvalidFormat { format, pattern } => {
                map.serialize_entry("origin", "string")?;
                map.serialize_entry("code", code)?;
                map.serialize_entry("format", format)?;
                map.serialize_entry("pattern", pattern)?;
            }
            Detail::InvalidUrl { note, pattern } => {
                map.serialize_entry("code", code)?;
                map.serialize_entry("format", "url")?;
                if let Some(note) = note {
                    map.serialize_entry("note", note)?;
                }
                if let Some(pattern) = pattern {
                    map.serialize_entry("pattern", pattern)?;
                }
            }
            Detail::InvalidText { format } => {
                map.serialize_entry("code", code)?;
                map.serialize_entry("format", format)?;
            }
            Detail::SeveralOptions { matches } => {
                map.serialize_entry("code", code)?;
                map.serialize_entry("errors", &[(); 0])?;
                map.serialize_entry("inclusive", &false)?;
                map.serialize_entry("matches", matches)?;
            }
            Detail::NotMultiple { divisor } => {
                map.serialize_entry("origin", "number")?;
                map.serialize_entry("code", code)?;
                map.serialize_entry("divisor", divisor)?;
            }
            Detail::Properties { too_big, limit } => {
                map.serialize_entry("origin", "object")?;
                map.serialize_entry("code", code)?;
                map.serialize_entry(if *too_big { "maximum" } else { "minimum" }, limit)?;
                map.serialize_entry("inclusive", &true)?;
                message_first = true;
                map.serialize_entry("message", &self.message)?;
            }
            Detail::Custom {
                message_first: first,
                params,
            } => {
                map.serialize_entry("code", code)?;
                message_first = *first;
                if message_first {
                    map.serialize_entry("message", &self.message)?;
                }
                if let Some(params) = params {
                    map.serialize_entry("params", params)?;
                }
            }
        }
        map.serialize_entry("path", &self.path)?;
        if !message_first {
            map.serialize_entry("message", &self.message)?;
        }
        map.end()
    }
}

/// Zod's `ZodError`. Its text is the issues as JSON, as its `message` is in JavaScript.
#[derive(Debug, Clone, PartialEq)]
pub struct ZodError {
    pub issues: Vec<Issue>,
}

impl ZodError {
    /// What `new ZodError([{ code: "custom", path, message }])` is.
    pub fn custom<P>(path: P, message: impl Into<String>) -> Self
    where
        P: IntoIterator,
        P::Item: Into<Segment>,
    {
        let mut issue = RawIssue::custom(message.into());
        issue.path = path.into_iter().map(Into::into).collect();
        Self {
            issues: vec![issue.finish()],
        }
    }

    /// `z.prettifyError(error)`
    pub fn prettify(&self) -> String {
        let mut issues: Vec<_> = self.issues.iter().collect();
        issues.sort_by_key(|issue| issue.path.len());
        let mut lines = Vec::new();
        for issue in issues {
            lines.push(format!("✖ {}", issue.message));
            if !issue.path.is_empty() {
                lines.push(format!("  → at {}", dot_path(&issue.path)));
            }
        }
        lines.join("\n")
    }

    /// `error.flatten()`: the messages about the whole value, and those about each property.
    pub fn flatten(&self) -> (Vec<&str>, IndexMap<String, Vec<&str>>) {
        let mut form = Vec::new();
        let mut fields: IndexMap<String, Vec<&str>> = IndexMap::new();
        for issue in &self.issues {
            match issue.path.first() {
                None => form.push(issue.message.as_str()),
                Some(field) => fields.entry(field.to_string()).or_default().push(&issue.message),
            }
        }
        (form, fields)
    }
}

/// `z.core.toDotPath(path)`: `rules[2].match["a-b"]`
pub fn dot_path(path: &[Segment]) -> String {
    let mut out = String::new();
    for segment in path {
        match segment {
            Segment::Index(index) => out.push_str(&format!("[{index}]")),
            Segment::Key(key) if key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$') => {
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(key);
            }
            Segment::Key(key) => out.push_str(&format!("[{}]", json::quote(key))),
        }
    }
    out
}

impl fmt::Display for ZodError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&json::stringify_indent(&self.issues, 2))
    }
}

impl std::error::Error for ZodError {}

/// A thrown `ZodError`.
impl From<ZodError> for orrery_base::OrreryError {
    fn from(error: ZodError) -> Self {
        Self::foreign(error)
    }
}
