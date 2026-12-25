//! Checks and normalizes what an agent sent, the way the SDK's Zod schemas do: a value read by its
//! schema has the schema's fields only, in the schema's order.
//!
//! This is the part of Zod 4 (and of the SDK's `core/schema-deserialize.js`) that those schemas
//! need, with the same messages, because an agent is told what was wrong with its request.

use orrery_js::string;
use serde_json::{Map, Value, json};

/// The largest integer Zod's `int` takes (`Number.MAX_SAFE_INTEGER`).
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
const MAX_UINT32: f64 = 4_294_967_295.0;

pub enum Schema {
    String,
    NonEmptyString,
    Url,
    Number,
    Boolean,
    Unknown,
    Literal(&'static str),
    /// `z.int().gte(0).max(4294967295)`
    Uint32,
    /// `wideInt()`: an integer without a safe-integer bound, since a 64-bit peer may send more.
    WideInt,
    /// `wideInt().gte(0)`
    WideCount,
    /// `z.record(z.string(), …)`
    Record(Box<Schema>),
    Array(Box<Schema>),
    /// `vecSkipError`: an array without the items that do not fit.
    ArraySkippingErrors(Box<Schema>),
    Object(Vec<(&'static str, Schema)>),
    Union(Vec<Schema>),
    /// A union of objects told apart by the text in `key`. The tag comes last in what is read.
    Tagged {
        key: &'static str,
        options: Vec<(&'static str, Schema)>,
        /// The variant for a tag that is none of the known ones.
        other: Option<Box<Schema>>,
    },
    /// `z.intersection`, of two objects.
    Both(Box<Schema>, Box<Schema>),
    Optional(Box<Schema>),
    Nullable(Box<Schema>),
    Nullish(Box<Schema>),
    /// `.optional().default(…)`
    Default(Box<Schema>, Value),
    /// `defaultOnError`: a malformed value reads as this one, or as absent.
    Catch(Box<Schema>, Option<Value>),
    /// `requiredDefaultOnError`: the same, but the field must be there.
    RequiredCatch(Box<Schema>, Value),
    /// `excludeKnownTags`: a known variant with the wrong payload is not a custom one.
    ExcludeTags(Box<Schema>, &'static str, Vec<&'static str>),
    /// `preserveCustomPayload`: a custom variant keeps the fields its schema does not name.
    CustomPayload(Box<Schema>, &'static str, Vec<&'static str>),
}

#[derive(Clone, Debug, PartialEq)]
enum Key {
    Name(String),
    Index(usize),
}

#[derive(Clone, Debug, PartialEq)]
enum Said {
    Message(String),
    /// No option of a union fits: what was wrong with each.
    Options(Vec<Vec<Issue>>),
}

#[derive(Clone, Debug, PartialEq)]
struct Issue {
    path: Vec<Key>,
    said: Said,
    /// Whether the value could still be read (`continue` of a Zod issue).
    goes_on: bool,
}

/// A value as read so far. `None` is JavaScript's `undefined`.
struct Read {
    value: Option<Value>,
    issues: Vec<Issue>,
    /// Fields of an object that were given and read as `undefined`, which is not the same as not
    /// having been read (`CustomPayload`).
    undefined: Vec<String>,
}

impl Read {
    fn ok(value: Option<Value>) -> Self {
        Read::with(value, Vec::new())
    }

    fn refused(message: String) -> Self {
        Read::with(None, vec![Issue::new(message, false)])
    }

    fn with(value: Option<Value>, issues: Vec<Issue>) -> Self {
        Read {
            value,
            issues,
            undefined: Vec::new(),
        }
    }

    fn aborted(&self) -> bool {
        self.issues.iter().any(|issue| !issue.goes_on)
    }
}

impl Issue {
    fn new(message: impl Into<String>, goes_on: bool) -> Self {
        Issue {
            path: Vec::new(),
            said: Said::Message(message.into()),
            goes_on,
        }
    }

    fn at(mut self, key: Key) -> Self {
        self.path.insert(0, key);
        self
    }
}

impl Schema {
    /// The value as the schema gives it, or what was wrong with it, as `ZodError.format()` tells it.
    pub fn parse(&self, input: Option<&Value>) -> Result<Option<Value>, Value> {
        let read = self.read(input);
        if read.issues.is_empty() {
            Ok(read.value)
        } else {
            Err(format_issues(&read.issues))
        }
    }

    fn read(&self, input: Option<&Value>) -> Read {
        match self {
            Schema::Unknown => Read::ok(input.cloned()),
            Schema::String | Schema::NonEmptyString | Schema::Url => {
                let Some(text) = input.and_then(Value::as_str) else {
                    let mut read = wrong_type("string", input);
                    // Zod checks the length of whatever has one.
                    if matches!(self, Schema::NonEmptyString) && input == Some(&json!([])) {
                        read.issues
                            .push(Issue::new("Too small: expected array to have >=1 items", true));
                    }
                    return read;
                };
                match self {
                    Schema::NonEmptyString if text.is_empty() => {
                        let short = Issue::new("Too small: expected string to have >=1 characters", true);
                        Read::with(input.cloned(), vec![short])
                    }
                    Schema::Url => {
                        let trimmed = string::trim(text);
                        if url::Url::parse(trimmed).is_ok() {
                            Read::ok(Some(trimmed.replace(['\t', '\n', '\r'], "").into()))
                        } else {
                            Read::with(input.cloned(), vec![Issue::new("Invalid URL", true)])
                        }
                    }
                    _ => Read::ok(input.cloned()),
                }
            }
            Schema::Boolean => match input {
                Some(Value::Bool(_)) => Read::ok(input.cloned()),
                _ => wrong_type("boolean", input),
            },
            Schema::Number | Schema::Uint32 | Schema::WideInt | Schema::WideCount => self.read_number(input),
            Schema::Literal(expected) => match input {
                Some(Value::String(text)) if text == expected => Read::ok(input.cloned()),
                _ => Read::refused(format!("Invalid input: expected \"{expected}\"")),
            },
            Schema::Record(of) => {
                let Some(Value::Object(entries)) = input else {
                    return wrong_type("record", input);
                };
                let mut read = Read::ok(None);
                let mut kept = Map::new();
                for (name, value) in entries {
                    if name == "__proto__" {
                        continue;
                    }
                    let entry = of.read(Some(value));
                    read.take(Key::Name(name.clone()), entry.issues);
                    if let Some(value) = entry.value {
                        kept.insert(name.clone(), value);
                    }
                }
                read.value = Some(Value::Object(kept));
                read
            }
            Schema::Array(of) => {
                let Some(Value::Array(items)) = input else {
                    return wrong_type("array", input);
                };
                let mut read = Read::ok(None);
                let mut kept = Vec::with_capacity(items.len());
                for (index, item) in items.iter().enumerate() {
                    let item = of.read(Some(item));
                    read.take(Key::Index(index), item.issues);
                    kept.extend(item.value);
                }
                read.value = Some(Value::Array(kept));
                read
            }
            Schema::ArraySkippingErrors(of) => match input {
                Some(Value::Array(items)) => {
                    let kept = items.iter().map(|item| of.read(Some(item)));
                    let kept = kept.filter(|item| item.issues.is_empty());
                    Read::ok(Some(Value::Array(kept.filter_map(|item| item.value).collect())))
                }
                _ => wrong_type("array", input),
            },
            Schema::Object(fields) => {
                let Some(Value::Object(given)) = input else {
                    return wrong_type("object", input);
                };
                let mut read = Read::ok(None);
                let mut kept = Map::new();
                for (name, field) in fields {
                    let field = field.read(given.get(*name));
                    read.take(Key::Name((*name).to_owned()), field.issues);
                    if let Some(value) = field.value {
                        kept.insert((*name).to_owned(), value);
                    } else if given.contains_key(*name) {
                        read.undefined.push((*name).to_owned());
                    }
                }
                read.value = Some(Value::Object(kept));
                read
            }
            Schema::Union(options) => {
                let mut results = Vec::with_capacity(options.len());
                for option in options {
                    let read = option.read(input);
                    if read.issues.is_empty() {
                        return read;
                    }
                    results.push(read);
                }
                no_option_fits(results)
            }
            Schema::Tagged { key, options, other } => {
                let tag = string_tag(input, key);
                if let Some((tag, option)) = options.iter().find(|(name, _)| Some(*name) == tag) {
                    let read = option.read(input);
                    if read.issues.is_empty() {
                        return tagged(read, key, tag);
                    }
                }
                let mut results = Vec::with_capacity(options.len() + 1);
                for (name, option) in options {
                    let mut read = option.read(input);
                    if tag == Some(*name) {
                        read = tagged(read, key, name);
                    } else {
                        // An input that is no object is refused by both halves.
                        let tag = match input {
                            Some(Value::Object(given)) => {
                                let mut wrong = Schema::Literal(name).read(given.get(*key));
                                wrong.issues = wrong
                                    .issues
                                    .into_iter()
                                    .map(|issue| issue.at(Key::Name((*key).to_owned())))
                                    .collect();
                                wrong
                            }
                            _ => wrong_type("object", input),
                        };
                        read.issues.extend(tag.issues);
                    }
                    results.push(read);
                }
                if let Some(other) = other {
                    let read = other.read(input);
                    if read.issues.is_empty() {
                        return read;
                    }
                    results.push(read);
                }
                no_option_fits(results)
            }
            Schema::Both(left, right) => {
                let (mut read, right) = (left.read(input), right.read(input));
                read.issues.extend(right.issues);
                read.undefined.extend(right.undefined);
                if let (Some(Value::Object(left)), Some(Value::Object(right))) = (&mut read.value, right.value) {
                    left.extend(right);
                }
                read
            }
            Schema::Optional(of) => match input {
                None => Read::ok(None),
                _ => of.read(input),
            },
            Schema::Nullable(of) => match input {
                Some(Value::Null) => Read::ok(input.cloned()),
                _ => of.read(input),
            },
            Schema::Nullish(of) => match input {
                None | Some(Value::Null) => Read::ok(input.cloned()),
                _ => of.read(input),
            },
            Schema::Default(of, default) => match input {
                None => Read::ok(Some(default.clone())),
                _ => of.read(input),
            },
            Schema::Catch(of, fallback) => {
                let read = of.read(input);
                if read.issues.is_empty() {
                    read
                } else {
                    Read::ok(fallback.clone())
                }
            }
            Schema::RequiredCatch(of, fallback) => {
                if input.is_none() {
                    return Read::refused("Required value is missing".to_owned());
                }
                let read = of.read(input);
                if read.issues.is_empty() {
                    read
                } else {
                    Read::ok(Some(fallback.clone()))
                }
            }
            Schema::ExcludeTags(of, key, known) => {
                let mut read = of.read(input);
                if let Some(tag) = string_tag(read.value.as_ref(), key)
                    && !read.aborted()
                    && known.contains(&tag)
                {
                    let message = format!(
                        "{key} {} is reserved by a known variant, but the value does not match that variant's schema",
                        orrery_js::json::quote(tag)
                    );
                    read.issues
                        .push(Issue::new(message, true).at(Key::Name((*key).to_owned())));
                }
                read
            }
            Schema::CustomPayload(of, key, known) => {
                let mut read = of.read(input);
                if !read.issues.is_empty() {
                    for issue in &mut read.issues {
                        issue.goes_on = false;
                    }
                    return Read::with(None, read.issues);
                }
                if let Some(tag) = string_tag(input, key)
                    && !known.contains(&tag)
                    && let (Some(Value::Object(kept)), Some(Value::Object(given))) = (&mut read.value, input)
                {
                    for (name, value) in given {
                        if name != "__proto__" && !kept.contains_key(name) && !read.undefined.contains(name) {
                            kept.insert(name.clone(), value.clone());
                        }
                    }
                }
                read
            }
        }
    }

    fn read_number(&self, input: Option<&Value>) -> Read {
        let Some(number) = input.filter(|value| value.is_number()).and_then(Value::as_f64) else {
            return wrong_type("number", input);
        };
        let mut read = Read::ok(input.cloned());
        let whole = number.fract() == 0.0;
        let not_whole = "Invalid input: expected int, received number";
        match self {
            Schema::Uint32 if !whole => return Read::refused(not_whole.to_owned()),
            Schema::Uint32 if number.abs() > MAX_SAFE_INTEGER => {
                let (size, sign) = if number > 0.0 {
                    ("Too big", "<=")
                } else {
                    ("Too small", ">=-")
                };
                read.issues.push(Issue::new(
                    format!("{size}: expected int to be {sign}{MAX_SAFE_INTEGER}"),
                    true,
                ));
            }
            Schema::WideInt | Schema::WideCount if !whole => read.issues.push(Issue::new(not_whole, true)),
            _ => {}
        }
        if matches!(self, Schema::Uint32 | Schema::WideCount) && number < 0.0 {
            read.issues
                .push(Issue::new("Too small: expected number to be >=0", true));
        }
        if matches!(self, Schema::Uint32) && number > MAX_UINT32 {
            read.issues
                .push(Issue::new("Invalid value: Expected uint32 to be <= 4294967295", true));
        }
        read
    }
}

impl Read {
    fn take(&mut self, key: Key, issues: Vec<Issue>) {
        self.issues
            .extend(issues.into_iter().map(|issue| issue.at(key.clone())));
    }
}

fn wrong_type(expected: &str, input: Option<&Value>) -> Read {
    let received = match input {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    };
    Read::refused(format!("Invalid input: expected {expected}, received {received}"))
}

/// The text an object has under `key`.
fn string_tag<'a>(value: Option<&'a Value>, key: &str) -> Option<&'a str> {
    value.and_then(Value::as_object)?.get(key)?.as_str()
}

fn tagged(mut read: Read, key: &str, tag: &str) -> Read {
    if let Some(Value::Object(kept)) = &mut read.value {
        kept.insert(key.to_owned(), tag.into());
    }
    read
}

/// The one option whose value could still be read tells what was wrong; otherwise every option does.
fn no_option_fits(mut results: Vec<Read>) -> Read {
    let mut readable = (0..results.len()).filter(|index| !results[*index].aborted());
    if let (Some(only), None) = (readable.next(), readable.next()) {
        return results.swap_remove(only);
    }
    let options = Said::Options(results.into_iter().map(|read| read.issues).collect());
    let issue = Issue {
        path: Vec::new(),
        said: options,
        goes_on: false,
    };
    Read::with(None, vec![issue])
}

/// `ZodError.format()`: the messages, in an object shaped as the value is.
fn format_issues(issues: &[Issue]) -> Value {
    let mut told = json!({ "_errors": [] });
    put_issues(&mut told, issues, &[]);
    orrery_js::json::normalize(&mut told);
    told
}

fn put_issues(told: &mut Value, issues: &[Issue], path: &[Key]) {
    for issue in issues {
        let path: Vec<Key> = path.iter().chain(&issue.path).cloned().collect();
        let message = match &issue.said {
            Said::Options(options) => {
                for issues in options {
                    put_issues(told, issues, &path);
                }
                continue;
            }
            Said::Message(message) => message,
        };
        let mut at = &mut *told;
        for key in path {
            let name = match key {
                Key::Name(name) => name,
                Key::Index(index) => index.to_string(),
            };
            // `_errors` is this format's own.
            if name == "_errors" {
                continue;
            }
            let Value::Object(fields) = at else { break };
            at = fields.entry(name).or_insert_with(|| json!({ "_errors": [] }));
        }
        if let Some(Value::Array(errors)) = at.get_mut("_errors") {
            errors.push(message.clone().into());
        }
    }
}
