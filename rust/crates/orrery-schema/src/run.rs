//! Runs a value through a schema with the same result as Zod 4.6.7: the same value or the same issues, in
//! the same order.
//!
//! The parts have the names they have in Zod's `core/schemas.ts` and `core/checks.ts`. `undefined` is
//! `None`. A property that is there with the value `undefined` cannot come from JSON, but code can
//! make one with [`Exotic::Undefined`]. The result leaves such a property out.

use std::borrow::Cow;
use std::sync::LazyLock;

use orrery_js::json::{self, Exotic, Map, Value};
use orrery_js::regexp::RegExp;
use orrery_js::{number, string};

use crate::function::{Body, Call, RefineCtx};
use crate::graph::{Absent, Check, Keys, Kind, Message, Node, Object, Rest, Rule, Schema};
use crate::issue::{Detail, RawIssue, Segment, ZodError};

/// `payload`: a value on its way through the schemas, and what they found.
struct Payload<'v> {
    value: Option<Cow<'v, Value>>,
    issues: Vec<RawIssue>,
    aborted: bool,
}

static UNDEFINED: LazyLock<Value> = LazyLock::new(|| Exotic::Undefined.into_value());

pub(crate) fn parse(schema: &Schema, value: Option<&Value>) -> Result<Value, ZodError> {
    let out = run(schema, Payload::new(defined(value).map(Cow::Borrowed)));
    if out.issues.is_empty() {
        // Only a schema that accepts `undefined` can give it.
        return Ok(out.value.map_or_else(|| UNDEFINED.clone(), Cow::into_owned));
    }
    Err(ZodError {
        issues: out.issues.into_iter().map(RawIssue::finish).collect(),
    })
}

fn defined(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| Exotic::of(value) != Some(Exotic::Undefined))
}

impl<'v> Payload<'v> {
    fn new(value: Option<Cow<'v, Value>>) -> Self {
        Self {
            value,
            issues: Vec::new(),
            aborted: false,
        }
    }

    fn into_owned<'any>(self) -> Payload<'any> {
        Payload {
            value: self.value.map(|value| Cow::Owned(value.into_owned())),
            issues: self.issues,
            aborted: self.aborted,
        }
    }

    /// What `payload.value` is to a function.
    fn seen(&self) -> &Value {
        self.value.as_deref().unwrap_or(&UNDEFINED)
    }

    /// `util.aborted(payload)`
    fn is_aborted(&self) -> bool {
        self.aborted || stops(&self.issues)
    }

    fn refuse(mut self, node: &Node, detail: Detail<RawIssue>) -> Self {
        let mut issue = RawIssue::new(detail);
        issue.message = message(&[node.error.as_ref()], self.seen());
        if issue.message.is_none() && matches!(issue.detail, Detail::InvalidType { .. }) {
            issue.received = received(self.value.as_deref());
        }
        self.issues.push(issue);
        self
    }

    fn refuse_type(self, node: &Node, expected: &'static str) -> Self {
        self.refuse(
            node,
            Detail::InvalidType {
                expected,
                received: None,
                format: None,
            },
        )
    }
}

fn stops(issues: &[RawIssue]) -> bool {
    issues.iter().any(|issue| issue.go_on != Some(true))
}

/// The first of these messages that there is. `None` is Zod's own.
fn message(from: &[Option<&Message>], input: &Value) -> Option<String> {
    from.iter().copied().flatten().find_map(|message| match message {
        Message::Text(text) => Some(text.clone()),
        Message::Made(call) => match call.body() {
            Some(Body::Error(make)) => make(input),
            _ => Some(call.unwritten().message.unwrap_or_default()),
        },
    })
}

/// The type of a value as Zod's messages name it.
fn received(value: Option<&Value>) -> Cow<'static, str> {
    let Some(value) = value else {
        return Cow::Borrowed("undefined");
    };
    Cow::Borrowed(match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => match Exotic::of(value) {
            None => "object",
            Some(Exotic::Undefined) => "undefined",
            Some(Exotic::NaN) => "NaN",
            Some(Exotic::Infinity) => "Infinity",
            Some(Exotic::NegativeInfinity) => "-Infinity",
            Some(Exotic::Instance(name)) => return Cow::Owned(name),
        },
    })
}

static NO_PROPERTIES: LazyLock<Map<String, Value>> = LazyLock::new(Map::new);

/// The properties of what `util.isObject` accepts. An object with a class of its own has none here.
fn object_of(value: &Value) -> Option<&Map<String, Value>> {
    match (value.as_object()?, Exotic::of(value)) {
        (map, None) => Some(map),
        (_, Some(Exotic::Instance(_))) => Some(&NO_PROPERTIES),
        _ => None,
    }
}

fn run<'v>(schema: &Schema, payload: Payload<'v>) -> Payload<'v> {
    let node = schema.node();
    let mut out = run_kind(node, payload);
    if !node.checks.is_empty() {
        run_checks(node, &mut out);
    }
    out
}

/// Runs a schema that makes a value of its own from a borrowed one.
fn made<'v>(payload: Payload<'v>, make: impl FnOnce(&Value, &mut Vec<RawIssue>) -> Value) -> Payload<'v> {
    let Payload {
        value,
        mut issues,
        aborted,
    } = payload;
    let value = value.map(|value| Cow::Owned(make(&value, &mut issues)));
    Payload { value, issues, aborted }
}

fn run_kind<'v>(node: &Node, mut payload: Payload<'v>) -> Payload<'v> {
    let value = payload.value.as_deref();
    match &node.kind {
        Kind::String => match value {
            Some(Value::String(_)) => payload,
            _ => payload.refuse_type(node, "string"),
        },
        Kind::Number => run_number(node, payload),
        Kind::Boolean => match value {
            Some(Value::Bool(_)) => payload,
            _ => payload.refuse_type(node, "boolean"),
        },
        Kind::Null => match value {
            Some(Value::Null) => payload,
            _ => payload.refuse_type(node, "null"),
        },
        Kind::Undefined => match value {
            None => payload,
            _ => payload.refuse_type(node, "undefined"),
        },
        Kind::Unknown | Kind::Custom => payload,
        Kind::Never => payload.refuse_type(node, "never"),
        Kind::Literal(values) | Kind::Enum(values) => {
            if value.is_some_and(|value| values.iter().any(|option| same(option, value))) {
                return payload;
            }
            let values = values.clone();
            payload.refuse(node, Detail::InvalidValue { values })
        }
        Kind::Array(of) => run_array(node, of, payload),
        Kind::Object(object) => match value.and_then(object_of) {
            Some(_) => made(payload, |value, issues| run_object(node, object, value, issues)),
            None => payload.refuse_type(node, "object"),
        },
        Kind::Record { key, value: of, keys } => match value {
            Some(Value::Object(_)) if value.and_then(Exotic::of).is_none() => made(payload, |value, issues| {
                let run = Record { node, key, of, keys };
                run.run(value, issues)
            }),
            _ => payload.refuse_type(node, "record"),
        },
        Kind::Union(options) => match options.as_slice() {
            [only] => run(only, payload),
            _ => run_union(node, options, payload),
        },
        Kind::Tagged { tag, of, options } => {
            let Some(object) = value.and_then(object_of) else {
                return payload.refuse_type(node, "object");
            };
            let found = defined(object.get(tag));
            let found = found.and_then(|found| options.iter().find(|(option, _)| same(option, found)));
            if let Some((_, at)) = found {
                return run(&of[*at], payload);
            }
            let detail = Detail::NoMatchingTag {
                tag: tag.clone(),
                options: options.iter().map(|(value, _)| value.clone()).collect(),
            };
            let mut out = payload.refuse(node, detail);
            if let Some(issue) = out.issues.last_mut() {
                issue.path.push(Segment::Key(tag.clone()));
            }
            out
        }
        Kind::Both(left, right) => run_both(left, right, payload),
        Kind::Tuple(items) => match value {
            Some(Value::Array(_)) => run_tuple(node, items, payload),
            _ => payload.refuse_type(node, "tuple"),
        },
        Kind::Optional(of) => {
            if payload.value.is_some() {
                return run(of, payload);
            }
            if of.node().absent == Absent::Filled {
                let filled = run(of, Payload::new(None));
                payload.value = filled.value.filter(|_| filled.issues.is_empty());
            }
            payload
        }
        Kind::Nullable(of) => match value {
            Some(Value::Null) => payload,
            _ => run(of, payload),
        },
        Kind::Default { of, value: default } => {
            if payload.value.is_some() {
                payload = run(of, payload);
            }
            if payload.value.is_none() {
                payload.value = Some(Cow::Owned(default.clone()));
            }
            payload
        }
        Kind::Pipe(from, to) => {
            let mut left = run(from, payload);
            let strays = |issue: &RawIssue| matches!(issue.detail, Detail::UnrecognizedKeys { .. });
            if !left.issues.iter().all(strays) {
                left.aborted = true;
                return left;
            }
            left.aborted = false;
            run(to, left)
        }
        Kind::Transform(call) => run_transform(node, call, payload),
        Kind::Lazy(of) => run(of, payload),
    }
}

/// `===`, for the values a literal can have.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::Array(_) | Value::Object(_), _) => false,
        _ => a == b,
    }
}

fn run_number<'v>(node: &Node, mut payload: Payload<'v>) -> Payload<'v> {
    let received = match payload.value.as_deref() {
        Some(Value::Number(n)) => {
            // Code can give a whole number as a float. Text never does, and the types expect an integer.
            if n.is_f64()
                && let Some(float) = n.as_f64()
                && number::is_integer(float)
            {
                payload.value = Some(Cow::Owned(json::number(float)));
            }
            return payload;
        }
        Some(value) => match Exotic::of(value) {
            Some(Exotic::NaN) => Some("NaN"),
            Some(Exotic::Infinity) => Some("Infinity"),
            Some(Exotic::NegativeInfinity) => Some("-Infinity"),
            _ => None,
        },
        None => None,
    };
    payload.refuse(
        node,
        Detail::InvalidType {
            expected: "number",
            received,
            format: None,
        },
    )
}

fn prefixed(segment: &Segment, issues: Vec<RawIssue>) -> impl Iterator<Item = RawIssue> {
    issues.into_iter().map(move |mut issue| {
        issue.path.insert(0, segment.clone());
        issue
    })
}

fn run_array<'v>(node: &Node, of: &Schema, mut payload: Payload<'v>) -> Payload<'v> {
    let Some(Value::Array(items)) = payload.value.as_deref() else {
        return payload.refuse_type(node, "array");
    };
    let past = node.caps.iter().find(|at| {
        let limit = node.checks[**at].rule.max_length();
        limit.is_some_and(|limit| items.len() as u64 > limit)
    });
    if let Some(at) = past {
        let start = payload.issues.len();
        apply(node, &node.checks[*at], &mut payload);
        if let Some(issue) = payload.issues.get_mut(start) {
            issue.go_on = Some(false);
        }
        return payload;
    }
    made(payload, |value, issues| {
        let items = value.as_array().map(Vec::as_slice).unwrap_or_default();
        let out = items.iter().enumerate().map(|(index, item)| {
            let result = run(of, Payload::new(defined(Some(item)).map(Cow::Borrowed)));
            issues.extend(prefixed(&Segment::Index(index), result.issues));
            result.value.map_or_else(|| UNDEFINED.clone(), Cow::into_owned)
        });
        Value::Array(out.collect())
    })
}

/// The object that is being made, with what `handlePropertyResult` needs.
struct Properties<'a> {
    input: &'a Map<String, Value>,
    out: Map<String, Value>,
}

impl Properties<'_> {
    fn read(&mut self, key: &str, of: &Schema, issues: &mut Vec<RawIssue>) {
        let there = self.input.get(key);
        let Node { absent, optional, .. } = of.node();
        if there.is_none() && *optional && *absent == Absent::Allowed {
            return;
        }
        let result = run(of, Payload::new(defined(there).map(Cow::Borrowed)));
        let failed = !result.issues.is_empty();
        if failed {
            if there.is_none() && *optional && *absent != Absent::Refused {
                return;
            }
            issues.extend(prefixed(&Segment::from(key), result.issues));
        }
        if there.is_none() && *absent == Absent::Refused {
            if !failed {
                let mut issue = RawIssue::new(Detail::Missing);
                issue.path.push(Segment::from(key));
                issues.push(issue);
            }
            return;
        }
        if let Some(value) = result.value {
            self.out.insert(key.to_owned(), value.into_owned());
        }
    }
}

fn run_object(node: &Node, object: &Object, value: &Value, issues: &mut Vec<RawIssue>) -> Value {
    let input = object_of(value).unwrap_or(&NO_PROPERTIES);
    let mut properties = Properties {
        input,
        out: Map::with_capacity(object.shape.len().min(input.len() + 4)),
    };
    for (key, of) in &object.shape {
        properties.read(key, of, issues);
    }
    let others = || input.keys().filter(|key| object.field(key).is_none());
    match &object.rest {
        Rest::Dropped => {}
        Rest::Refused => refuse_keys(node, others().cloned().collect(), value, issues),
        Rest::Read(of) => {
            for key in others().filter(|key| *key != "__proto__") {
                properties.read(key, of, issues);
            }
            json::order_index_keys(&mut properties.out);
        }
    }
    Value::Object(properties.out)
}

/// Keys that a value should not have. The value itself is as it should be, so its checks still run.
fn refuse_keys(node: &Node, keys: Vec<String>, value: &Value, issues: &mut Vec<RawIssue>) {
    if keys.is_empty() {
        return;
    }
    let mut issue = RawIssue::new(Detail::UnrecognizedKeys { keys });
    issue.message = message(&[node.error.as_ref()], value);
    issue.go_on = Some(true);
    issues.push(issue);
}

struct Record<'a> {
    node: &'a Node,
    key: &'a Schema,
    of: &'a Schema,
    keys: &'a Keys,
}

/// A value as the name of a property.
fn property(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(n)) => number::to_string(n.as_f64().unwrap_or(f64::NAN)),
        Some(other) => other.to_string(),
    }
}

impl Record<'_> {
    fn run(&self, value: &Value, issues: &mut Vec<RawIssue>) -> Value {
        let input = object_of(value).unwrap_or(&NO_PROPERTIES);
        let mut out = Map::with_capacity(input.len());
        let mut unknown = Vec::new();
        if let Keys::All(keys) = self.keys {
            for key in keys {
                let name = property(Some(key));
                let result = run(self.key, Payload::new(Some(Cow::Borrowed(key))));
                if !result.issues.is_empty() {
                    issues.push(self.bad_key(result.issues, key));
                    continue;
                }
                self.read(&name, property(result.value.as_deref()), input, &mut out, issues);
            }
            let others = input.keys().filter(|key| !keys.iter().any(|known| property(Some(known)) == **key));
            unknown.extend(others.cloned());
        } else {
            for name in input.keys().filter(|name| *name != "__proto__") {
                let key = Value::String(name.clone());
                let mut result = run(self.key, Payload::new(Some(Cow::Borrowed(&key))));
                if !result.issues.is_empty()
                    && NUMERIC.test(name)
                    && let Ok(number) = name.parse::<f64>()
                {
                    let retry = run(self.key, Payload::new(Some(Cow::Owned(json::number(number)))));
                    if retry.issues.is_empty() {
                        result = retry;
                    }
                }
                if result.issues.is_empty() {
                    self.read(name, property(result.value.as_deref()), input, &mut out, issues);
                } else if matches!(self.keys, Keys::Known) {
                    unknown.push(name.clone());
                } else {
                    issues.push(self.bad_key(result.issues, &key));
                }
            }
        }
        refuse_keys(self.node, unknown, value, issues);
        json::order_index_keys(&mut out);
        Value::Object(out)
    }

    fn read(
        &self,
        name: &str,
        key: String,
        input: &Map<String, Value>,
        out: &mut Map<String, Value>,
        issues: &mut Vec<RawIssue>,
    ) {
        if key == "__proto__" {
            return;
        }
        let result = run(self.of, Payload::new(defined(input.get(name)).map(Cow::Borrowed)));
        issues.extend(prefixed(&Segment::from(name), result.issues));
        if let Some(value) = result.value {
            out.insert(key, value.into_owned());
        }
    }

    fn bad_key(&self, issues: Vec<RawIssue>, key: &Value) -> RawIssue {
        let mut issue = RawIssue::new(Detail::InvalidKey { issues });
        issue.message = message(&[self.node.error.as_ref()], key);
        issue.path.push(Segment::Key(property(Some(key))));
        issue
    }
}

static NUMERIC: LazyLock<&RegExp> = LazyLock::new(|| orrery_js::regexp!(r"^-?\d+(?:\.\d+)?$"));

fn run_union<'v>(node: &Node, options: &[Schema], payload: Payload<'v>) -> Payload<'v> {
    let Payload { value, issues, aborted } = payload;
    // An option reads the value where it is. One that was made on the way is copied out at the end.
    match value {
        None => try_options(node, options, None, issues, aborted),
        Some(Cow::Borrowed(value)) => try_options(node, options, Some(value), issues, aborted),
        Some(Cow::Owned(value)) => try_options(node, options, Some(&value), issues, aborted).into_owned(),
    }
}

fn try_options<'v>(
    node: &Node,
    options: &[Schema],
    value: Option<&'v Value>,
    issues: Vec<RawIssue>,
    aborted: bool,
) -> Payload<'v> {
    let mut failed = Vec::with_capacity(options.len());
    for option in options {
        let result = run(option, Payload::new(value.map(Cow::Borrowed)));
        if result.issues.is_empty() {
            return result;
        }
        failed.push(result);
    }
    // One option that found nothing worse than a failed refinement is the one that was meant.
    let mut close = failed.iter().enumerate().filter(|(_, result)| !result.is_aborted());
    if let (Some((at, _)), None) = (close.next(), close.next()) {
        return failed.swap_remove(at);
    }
    let payload = Payload {
        value: value.map(Cow::Borrowed),
        issues,
        aborted,
    };
    let errors = failed.into_iter().map(|result| result.issues).collect();
    payload.refuse(node, Detail::InvalidUnion { errors })
}

/// Which sides of an intersection refuse a key. Only one that both refuse is an issue.
#[derive(Default)]
struct Strays {
    keys: Vec<(String, [bool; 2])>,
    unknown: Option<RawIssue>,
    bad: Vec<(String, RawIssue)>,
}

impl Strays {
    fn refuse(&mut self, key: &str, side: usize) {
        let at = self.keys.iter().position(|(known, _)| known == key).unwrap_or_else(|| {
            self.keys.push((key.to_owned(), [false; 2]));
            self.keys.len() - 1
        });
        self.keys[at].1[side] = true;
    }

    /// Takes the issue if it is about a key.
    fn take(&mut self, issue: RawIssue, side: usize) -> Option<RawIssue> {
        match (&issue.detail, issue.path.as_slice()) {
            (Detail::UnrecognizedKeys { keys }, []) => {
                for key in &keys.clone() {
                    self.refuse(key, side);
                }
                self.unknown.get_or_insert(issue);
            }
            (Detail::InvalidKey { .. }, [key]) => {
                let key = key.to_string();
                self.refuse(&key, side);
                if !self.bad.iter().any(|(known, _)| *known == key) {
                    self.bad.push((key, issue));
                }
            }
            _ => return Some(issue),
        }
        None
    }

    fn finish(self, issues: &mut Vec<RawIssue>) {
        let both = self.keys.into_iter().filter(|(_, sides)| *sides == [true; 2]);
        let mut both: Vec<_> = both.map(|(key, _)| key).collect();
        if let Some(mut issue) = self.unknown
            && let Detail::UnrecognizedKeys { keys } = &mut issue.detail
        {
            let (known, others) = both.into_iter().partition(|key| keys.contains(key));
            both = others;
            *keys = known;
            if !keys.is_empty() {
                issues.push(issue);
            }
        }
        for (key, issue) in self.bad {
            if both.contains(&key) {
                issues.push(issue);
            }
        }
    }
}

fn run_both<'v>(left: &Schema, right: &Schema, payload: Payload<'v>) -> Payload<'v> {
    let Payload {
        value,
        mut issues,
        aborted,
    } = payload;
    let mut strays = Strays::default();
    let mut sides = [left, right].into_iter().enumerate().map(|(side, of)| {
        let result = run(of, Payload::new(value.as_deref().map(Cow::Borrowed)));
        for issue in result.issues {
            issues.extend(strays.take(issue, side));
        }
        result.value.map(Cow::into_owned)
    });
    let (left, right) = (sides.next().flatten(), sides.next().flatten());
    drop(sides);
    strays.finish(&mut issues);
    match merge(left, right, &mut Vec::new()) {
        Ok(merged) => Payload {
            value: merged.map(Cow::Owned),
            issues,
            aborted,
        },
        Err(path) => {
            // Zod throws here if there are no other issues: the two schemas made different values.
            if !aborted && !stops(&issues) {
                let path = json::stringify(&path);
                issues.push(RawIssue::custom(format!("Unmergable intersection. Error path: {path}")));
            }
            Payload { value, issues, aborted }
        }
    }
}

/// `mergeValues`: one value from two that are the same where both have something.
fn merge(a: Option<Value>, b: Option<Value>, path: &mut Vec<Segment>) -> Result<Option<Value>, Vec<Segment>> {
    match (a, b) {
        (Some(Value::Object(mut a)), Some(Value::Object(b))) => {
            for (key, value) in b {
                if key == "__proto__" {
                    continue;
                }
                path.push(Segment::Key(key.clone()));
                let merged = match a.get_mut(&key).map(Value::take) {
                    Some(old) => merge(Some(old), Some(value), path)?,
                    None => Some(value),
                };
                path.pop();
                if let Some(merged) = merged {
                    a.insert(key, merged);
                }
            }
            a.shift_remove("__proto__");
            Ok(Some(Value::Object(a)))
        }
        (Some(Value::Array(a)), Some(Value::Array(b))) => {
            if a.len() != b.len() {
                return Err(std::mem::take(path));
            }
            let mut out = Vec::with_capacity(a.len());
            for (index, (a, b)) in a.into_iter().zip(b).enumerate() {
                path.push(Segment::Index(index));
                out.extend(merge(Some(a), Some(b), path)?);
                path.pop();
            }
            Ok(Some(Value::Array(out)))
        }
        (None, None) => Ok(None),
        (Some(a), Some(b)) if same(&a, &b) => Ok(Some(a)),
        _ => Err(std::mem::take(path)),
    }
}

fn run_tuple<'v>(node: &Node, items: &[Schema], payload: Payload<'v>) -> Payload<'v> {
    // Past these, every item can be absent from the input, and from the result.
    let after = |keeps: fn(&Node) -> bool| {
        let last = items.iter().rposition(|item| keeps(item.node()));
        last.map_or(0, |at| at + 1)
    };
    let needed = after(|node| node.absent == Absent::Refused);
    let kept = after(|node| !node.optional);
    let length = payload.seen().as_array().map_or(0, Vec::len);
    let size = |too_big, limit: usize| Detail::Size {
        origin: "array",
        too_big,
        limit: Value::from(limit),
        inclusive: true,
        exact: false,
    };
    if length < needed {
        let mut out = payload.refuse(node, size(false, needed));
        out.value = Some(Cow::Owned(Value::Array(Vec::new())));
        return out;
    }
    let payload = if length > items.len() {
        payload.refuse(node, size(true, items.len()))
    } else {
        payload
    };
    made(payload, |value, issues| {
        let input = value.as_array().map(Vec::as_slice).unwrap_or_default();
        let mut out: Vec<Option<Value>> = Vec::with_capacity(items.len());
        for (index, item) in items.iter().enumerate() {
            let can_end = index >= input.len() && index >= kept;
            if can_end && item.node().absent == Absent::Allowed {
                break;
            }
            let result = run(item, Payload::new(defined(input.get(index)).map(Cow::Borrowed)));
            if !result.issues.is_empty() {
                if can_end {
                    break;
                }
                issues.extend(prefixed(&Segment::Index(index), result.issues));
            }
            out.push(result.value.map(Cow::into_owned));
        }
        while out.len() > input.len() && items[out.len() - 1].node().optional && out.last() == Some(&None) {
            out.pop();
        }
        let out = out.into_iter().map(|value| value.unwrap_or_else(|| UNDEFINED.clone()));
        Value::Array(out.collect())
    })
}

fn run_transform<'v>(node: &Node, call: &Call, payload: Payload<'v>) -> Payload<'v> {
    let Payload {
        value,
        mut issues,
        aborted,
    } = payload;
    let value = value.map_or_else(|| UNDEFINED.clone(), Cow::into_owned);
    let value = match call.body() {
        Some(Body::Transform(transform)) => {
            let input = value.clone();
            let mut ctx = RefineCtx::with(&call.given, None);
            let out = transform(value, &mut ctx);
            add_issues(ctx, &[node.error.as_ref()], &input, &mut issues);
            out
        }
        _ => {
            issues.push(call.unwritten());
            value
        }
    };
    let value = Some(value).filter(|value| defined(Some(value)).is_some());
    Payload {
        value: value.map(Cow::Owned),
        issues,
        aborted,
    }
}

/// Moves the issues of a function, and gives a message to those it left without.
fn add_issues(ctx: RefineCtx, messages: &[Option<&Message>], input: &Value, issues: &mut Vec<RawIssue>) {
    issues.extend(ctx.issues.into_iter().map(|mut issue| {
        issue.message = issue.message.or_else(|| message(messages, input));
        issue
    }));
}

fn run_checks(node: &Node, payload: &mut Payload<'_>) {
    let mut aborted = payload.is_aborted();
    for check in &node.checks {
        let sized = matches!(check.rule, Rule::MinLength(_) | Rule::MaxLength(_) | Rule::Length(_));
        if sized {
            // These run even after a wrong type, on anything that has a length.
            let refused = payload.aborted || payload.issues.iter().any(|issue| issue.go_on == Some(false));
            if refused || length(payload.seen()).is_none() {
                continue;
            }
        } else if aborted {
            continue;
        }
        let before = payload.issues.len();
        apply(node, check, payload);
        aborted = aborted || (payload.issues.len() > before && (payload.aborted || stops(&payload.issues[before..])));
    }
}

/// `value.length` as a number, and whether it is text, whose characters count and not its units.
fn length(value: &Value) -> Option<(f64, bool)> {
    match value {
        Value::String(text) => Some((string::len(text) as f64, true)),
        Value::Array(items) => Some((items.len() as f64, false)),
        Value::Object(map) => {
            let own = map.get("length").and_then(|own| defined(Some(own)))?;
            let own = match own {
                Value::Null => 0.0,
                Value::Bool(own) => f64::from(u8::from(*own)),
                Value::Number(own) => own.as_f64().unwrap_or(f64::NAN),
                Value::String(own) => number::from_string(own),
                Value::Array(_) | Value::Object(_) => f64::NAN,
            };
            Some((own, false))
        }
        _ => None,
    }
}

/// Runs one check. It adds its issue to the payload.
fn apply(node: &Node, check: &Check, payload: &mut Payload<'_>) {
    let messages = [check.error.as_ref(), node.error.as_ref()];
    let go_on = Some(!check.stops);
    let detail = match &check.rule {
        Rule::MinLength(limit) => failed_size(payload.seen(), Some(*limit), None),
        Rule::MaxLength(limit) => failed_size(payload.seen(), None, Some(*limit)),
        Rule::Length(limit) => failed_size(payload.seen(), Some(*limit), Some(*limit)),
        Rule::AtLeast { limit, inclusive } => {
            let value = payload.seen().as_f64().unwrap_or(f64::NAN);
            let fits = if *inclusive { value >= *limit } else { value > *limit };
            (!fits).then(|| number_size(false, *limit, *inclusive))
        }
        Rule::AtMost { limit, inclusive } => {
            let value = payload.seen().as_f64().unwrap_or(f64::NAN);
            let fits = if *inclusive { value <= *limit } else { value < *limit };
            (!fits).then(|| number_size(true, *limit, *inclusive))
        }
        Rule::Integer => {
            let value = payload.seen().as_f64().unwrap_or(f64::NAN);
            if !number::is_integer(value) {
                let mut issue = RawIssue::new(Detail::InvalidType {
                    expected: "int",
                    received: None,
                    format: Some("safeint"),
                });
                issue.go_on = Some(false);
                issue.received = received(payload.value.as_deref());
                issue.message = message(&messages, payload.seen());
                payload.issues.push(issue);
                return;
            }
            (!number::is_safe_integer(value)).then_some(Detail::Unsafe { too_big: value > 0.0 })
        }
        Rule::Pattern { format, regexp } => {
            let fits = payload.seen().as_str().is_some_and(|text| regexp.test(text));
            (!fits).then(|| Detail::InvalidFormat {
                format: format.clone(),
                pattern: regexp.to_string(),
            })
        }
        Rule::Url { protocol } => match read_url(payload.seen().as_str().unwrap_or_default(), protocol.as_ref()) {
            Ok(url) => {
                payload.value = Some(Cow::Owned(Value::String(url)));
                None
            }
            Err(detail) => Some(detail),
        },
        Rule::Trim => {
            if let Some(Value::String(text)) = payload.value.as_deref() {
                let trimmed = string::trim(text);
                if trimmed.len() != text.len() {
                    payload.value = Some(Cow::Owned(Value::String(trimmed.to_owned())));
                }
            }
            None
        }
        Rule::Is { call, path } => {
            let fits = match call.body() {
                Some(Body::Is(is)) => is(payload.seen()),
                Some(Body::IsGiven(is)) => is(payload.seen(), &call.given),
                _ => {
                    payload.issues.push(call.unwritten());
                    return;
                }
            };
            if !fits {
                let mut issue = RawIssue::custom(String::new());
                issue.path.clone_from(path);
                issue.message = message(&messages, payload.seen());
                issue.go_on = go_on;
                payload.issues.push(issue);
            }
            return;
        }
        Rule::Issues(call) => {
            let Some(Body::Issues(find)) = call.body() else {
                payload.issues.push(call.unwritten());
                return;
            };
            let mut ctx = RefineCtx::with(&call.given, go_on);
            find(payload.seen(), &mut ctx);
            let mut issues = std::mem::take(&mut payload.issues);
            add_issues(ctx, &messages, payload.seen(), &mut issues);
            payload.issues = issues;
            return;
        }
    };
    if let Some(detail) = detail {
        let mut issue = RawIssue::new(detail);
        issue.message = message(&messages, payload.seen());
        issue.go_on = go_on;
        payload.issues.push(issue);
    }
}

fn failed_size(value: &Value, min: Option<u64>, max: Option<u64>) -> Option<Detail<RawIssue>> {
    let (units, is_text) = length(value)?;
    let mut length = units;
    let limit = max.or(min)?;
    // A character is one or two units, so most text need not be counted.
    if is_text && let Some(text) = value.as_str() {
        let count = match (min, max) {
            (Some(min), None) => units >= min as f64 && units < (min * 2) as f64,
            _ => units > max.unwrap_or_default() as f64 || min == max,
        };
        if count {
            length = string::code_point_len(text) as f64;
        }
    }
    let limit_float = limit as f64;
    let fits = match (min, max) {
        (Some(_), Some(_)) => length == limit_float,
        (Some(_), None) => length >= limit_float,
        _ => length <= limit_float,
    };
    let exact = min.is_some() && max.is_some();
    (!fits).then(|| Detail::Size {
        origin: match value {
            Value::Array(_) => "array",
            Value::String(_) => "string",
            _ => "unknown",
        },
        too_big: if exact { length > limit_float } else { max.is_some() },
        limit: Value::from(limit),
        inclusive: true,
        exact,
    })
}

fn number_size(too_big: bool, limit: f64, inclusive: bool) -> Detail<RawIssue> {
    Detail::Size {
        origin: "number",
        too_big,
        limit: json::number(limit),
        inclusive,
        exact: false,
    }
}

/// The text a URL check gives: without space around it, and without the line ends a URL parser skips.
fn read_url(text: &str, protocol: Option<&RegExp>) -> Result<String, Detail<RawIssue>> {
    let refused = |note, pattern| Detail::InvalidUrl { note, pattern };
    let trimmed = string::trim(text);
    if let Some(protocol) = protocol
        && protocol.source() == "^https?$"
        && !HTTP.test(trimmed)
    {
        return Err(refused(Some("Invalid URL format"), None));
    }
    let Ok(url) = url::Url::parse(trimmed) else {
        return Err(refused(None, None));
    };
    if let Some(protocol) = protocol
        && !protocol.test(url.scheme())
    {
        return Err(refused(Some("Invalid protocol"), Some(protocol.source().into_owned())));
    }
    Ok(trimmed.replace(['\t', '\n', '\r'], ""))
}

static HTTP: LazyLock<&RegExp> = LazyLock::new(|| orrery_js::regexp!(r"^https?:\/\/", "i"));
