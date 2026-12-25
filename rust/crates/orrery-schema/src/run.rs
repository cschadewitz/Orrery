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

use crate::formats;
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
    let mut payload = Payload::new(defined(value));
    run(schema, &mut payload);
    if payload.issues.is_empty() {
        return Ok(payload.into_value());
    }
    Err(ZodError {
        issues: payload.issues.into_iter().map(RawIssue::finish).collect(),
    })
}

fn defined(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| Exotic::of(value) != Some(Exotic::Undefined))
}

impl<'v> Payload<'v> {
    fn new(value: Option<&'v Value>) -> Self {
        Self {
            value: value.map(Cow::Borrowed),
            issues: Vec::new(),
            aborted: false,
        }
    }

    /// The value, for a place that cannot be left out: an item of a list.
    fn into_value(self) -> Value {
        self.value.map_or_else(|| UNDEFINED.clone(), Cow::into_owned)
    }

    /// What `payload.value` is to a function.
    fn seen(&self) -> &Value {
        self.value.as_deref().unwrap_or(&UNDEFINED)
    }

    /// `util.aborted(payload)`
    fn is_aborted(&self) -> bool {
        self.aborted || stops(&self.issues)
    }

    #[inline(never)]
    fn refuse(&mut self, node: &Node, detail: Detail<RawIssue>) {
        let mut issue = RawIssue::new(detail);
        issue.message = message(&[node.error.as_ref()], self.seen());
        if issue.message.is_none() && matches!(issue.detail, Detail::InvalidType { .. }) {
            issue.received = received(self.value.as_deref());
        }
        self.issues.push(issue);
    }

    #[inline(never)]
    fn refuse_type(&mut self, node: &Node, expected: &'static str) {
        let detail = Detail::InvalidType {
            expected,
            code_first: matches!(node.kind, Kind::Tagged { .. } | Kind::NonOptional(_)),
            received: None,
            format: None,
        };
        self.refuse(node, detail);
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

/// Runs a schema. The value in the payload becomes the schema's result.
///
/// A schema can hold itself, so this goes as deep as the value does: [`json::MAX_DEPTH`] lists in lists, with
/// two or three schemas for each. That takes under 2 MB of stack, because the functions on the way are kept
/// apart: together they would each time need the room of the largest.
fn run(schema: &Schema, payload: &mut Payload<'_>) {
    crate::with_stack(|| run_here(schema.node(), payload));
}

fn run_here(node: &Node, payload: &mut Payload<'_>) {
    match &node.kind {
        Kind::Lazy(of) => run(of, payload),
        Kind::Array(of) => run_array(node, of, payload),
        Kind::Object(object) => run_object(node, object, payload),
        Kind::Record { key, value: of, keys } => run_record(node, &Record { node, key, of, keys }, payload),
        Kind::Union(options) => run_union(node, options, payload),
        Kind::Tagged { tag, of, options } => {
            if let Some(at) = find_tag(node, tag, options, payload) {
                run(&of[at], payload);
            }
        }
        Kind::Both(left, right) => run_both([left, right], payload),
        Kind::OneOf(options) => run_one_of(node, options, payload),
        Kind::Tuple { items, rest } => run_tuple(node, items, rest.as_ref(), payload),
        Kind::Optional(of) => {
            if payload.value.is_some() {
                run(of, payload);
            } else if of.node().absent == Absent::Filled {
                fill(of, payload);
            }
        }
        Kind::NonOptional(of) => {
            run(of, payload);
            if payload.issues.is_empty() && payload.value.is_none() {
                payload.refuse_type(node, "nonoptional");
            }
        }
        Kind::Nullable(of) => {
            if payload.value.as_deref() != Some(&Value::Null) {
                run(of, payload);
            }
        }
        Kind::Default { of, value } => {
            if payload.value.is_some() {
                run(of, payload);
            }
            if payload.value.is_none() {
                payload.value = Some(Cow::Owned(value.clone()));
            }
        }
        Kind::Pipe(from, to) => {
            run(from, payload);
            let stray = |issue: &RawIssue| matches!(issue.detail, Detail::UnrecognizedKeys { .. });
            payload.aborted = !payload.issues.iter().all(stray);
            if !payload.aborted {
                run(to, payload);
            }
        }
        Kind::Transform(call) => run_transform(node, call, payload),
        _ => run_leaf(node, payload),
    }
    if !node.checks.is_empty() {
        run_checks(node, payload);
    }
}

/// A schema without others in it.
#[inline(never)]
fn run_leaf(node: &Node, payload: &mut Payload<'_>) {
    let value = payload.value.as_deref();
    let (fits, expected) = match &node.kind {
        Kind::String => (matches!(value, Some(Value::String(_))), "string"),
        Kind::Number => return run_number(node, payload),
        Kind::Boolean => (matches!(value, Some(Value::Bool(_))), "boolean"),
        Kind::Null => (matches!(value, Some(Value::Null)), "null"),
        Kind::Undefined => (value.is_none(), "undefined"),
        Kind::Never => (false, "never"),
        Kind::Literal(values) | Kind::Enum(values) => {
            if !value.is_some_and(|value| values.iter().any(|option| same(option, value))) {
                let values = values.clone();
                payload.refuse(node, Detail::InvalidValue { values });
            }
            return;
        }
        _ => return,
    };
    if !fits {
        payload.refuse_type(node, expected);
    }
}

/// The value that a schema has for a property that is not there. Its issues are dropped.
#[inline(never)]
fn fill(of: &Schema, payload: &mut Payload<'_>) {
    let mut filled = Payload::new(None);
    run(of, &mut filled);
    if filled.issues.is_empty() {
        payload.value = filled.value.map(|value| Cow::Owned(value.into_owned()));
    }
}

/// Which option of a discriminated union the value's tag picks. Its issue is in the payload if none.
#[inline(never)]
fn find_tag(node: &Node, tag: &str, options: &[(Value, usize)], payload: &mut Payload<'_>) -> Option<usize> {
    let Some(object) = payload.value.as_deref().and_then(object_of) else {
        payload.refuse_type(node, "object");
        return None;
    };
    let found = defined(object.get(tag));
    if let Some((_, at)) = found.and_then(|found| options.iter().find(|(option, _)| same(option, found))) {
        return Some(*at);
    }
    let detail = Detail::NoMatchingTag {
        tag: tag.to_owned(),
        options: options.iter().map(|(value, _)| value.clone()).collect(),
    };
    payload.refuse(node, detail);
    if let Some(issue) = payload.issues.last_mut() {
        issue.path.push(Segment::from(tag));
    }
    None
}

/// `===`, for the values a literal can have.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::Array(_) | Value::Object(_), _) => false,
        _ => a == b,
    }
}

#[inline(never)]
fn run_number(node: &Node, payload: &mut Payload<'_>) {
    let received = match payload.value.as_deref() {
        Some(Value::Number(n)) => {
            // Code can give a whole number as a float. Text never does, and the types expect an integer.
            if n.is_f64()
                && let Some(float) = n.as_f64()
                && number::is_integer(float)
            {
                payload.value = Some(Cow::Owned(json::number(float)));
            }
            return;
        }
        Some(value) => match Exotic::of(value) {
            Some(Exotic::NaN) => Some("NaN"),
            Some(Exotic::Infinity) => Some("Infinity"),
            Some(Exotic::NegativeInfinity) => Some("-Infinity"),
            _ => None,
        },
        None => None,
    };
    let detail = Detail::InvalidType {
        expected: "number",
        code_first: false,
        received,
        format: None,
    };
    payload.refuse(node, detail);
}

/// Moves the issues of a part to those of the whole.
#[inline(never)]
fn move_issues(part: &mut Payload<'_>, segment: &Segment, issues: &mut Vec<RawIssue>) {
    issues.extend(part.issues.drain(..).map(|mut issue| {
        issue.path.insert(0, segment.clone());
        issue
    }));
}

#[inline(never)]
fn run_array(node: &Node, of: &Schema, payload: &mut Payload<'_>) {
    let Some(Value::Array(items)) = payload.value.as_deref() else {
        payload.refuse_type(node, "array");
        return;
    };
    if is_past_cap(node, items.len()) {
        refuse_past_cap(node, items.len(), payload);
        return;
    }
    let mut out = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let mut part = Payload::new(defined(Some(item)));
        run(of, &mut part);
        if !part.issues.is_empty() {
            move_issues(&mut part, &Segment::Index(index), &mut payload.issues);
        }
        out.push(part.into_value());
    }
    payload.value = Some(Cow::Owned(Value::Array(out)));
}

fn is_past_cap(node: &Node, length: usize) -> bool {
    let mut limits = node.caps.iter().filter_map(|at| node.checks[*at].rule.max_length());
    limits.any(|limit| length as f64 > limit)
}

/// `capSize`: a list that is too long is refused before its items are read.
#[inline(never)]
fn refuse_past_cap(node: &Node, length: usize, payload: &mut Payload<'_>) {
    let past = node.caps.iter().map(|at| &node.checks[*at]);
    let mut past = past.filter(|check| check.rule.max_length().is_some_and(|limit| length as f64 > limit));
    if let Some(check) = past.next() {
        let start = payload.issues.len();
        apply(node, check, payload);
        if let Some(issue) = payload.issues.get_mut(start) {
            issue.go_on = Some(false);
        }
    }
}

/// The object that is being made, with what `handlePropertyResult` needs.
struct Properties<'a> {
    input: &'a Map<String, Value>,
    out: Map<String, Value>,
}

impl Properties<'_> {
    #[inline(never)]
    fn read(&mut self, key: &str, of: &Schema, issues: &mut Vec<RawIssue>) {
        let there = self.input.get(key);
        let Node { absent, optional, .. } = of.node();
        if there.is_none() && *optional && *absent == Absent::Allowed {
            return;
        }
        let mut part = Payload::new(defined(there));
        run(of, &mut part);
        let failed = !part.issues.is_empty();
        if failed {
            if there.is_none() && *optional && *absent != Absent::Refused {
                return;
            }
            move_issues(&mut part, &Segment::from(key), issues);
        }
        if there.is_none() && *absent == Absent::Refused {
            if !failed {
                push_missing(key, issues);
            }
            return;
        }
        if let Some(value) = part.value {
            self.out.insert(key.to_owned(), value.into_owned());
        }
    }
}

#[inline(never)]
fn push_missing(key: &str, issues: &mut Vec<RawIssue>) {
    let mut issue = RawIssue::new(Detail::Missing);
    issue.path.push(Segment::from(key));
    issues.push(issue);
}

#[inline(never)]
fn run_object(node: &Node, object: &Object, payload: &mut Payload<'_>) {
    let Some(input) = payload.value.as_deref().and_then(object_of) else {
        payload.refuse_type(node, "object");
        return;
    };
    let mut properties = Properties {
        input,
        out: Map::with_capacity(object.shape.len().min(input.len() + 4)),
    };
    // Zod sets no key of this name, so it never reads one either.
    for (key, of) in object.shape.iter().filter(|(key, _)| key != "__proto__") {
        properties.read(key, of, &mut payload.issues);
    }
    match &object.rest {
        Rest::Dropped => {}
        Rest::Refused => {
            let others = input.keys().filter(|key| object.field(key).is_none());
            refuse_keys(
                node,
                others.cloned().collect(),
                payload.value.as_deref(),
                &mut payload.issues,
            );
        }
        Rest::Read(of) => {
            for key in input
                .keys()
                .filter(|key| object.field(key).is_none() && *key != "__proto__")
            {
                properties.read(key, of, &mut payload.issues);
            }
            json::order_index_keys(&mut properties.out);
        }
    }
    payload.value = Some(Cow::Owned(Value::Object(properties.out)));
}

/// Keys that a value should not have. The value itself is as it should be, so its checks still run.
#[inline(never)]
fn refuse_keys(node: &Node, keys: Vec<String>, value: Option<&Value>, issues: &mut Vec<RawIssue>) {
    if keys.is_empty() {
        return;
    }
    let mut issue = RawIssue::new(Detail::UnrecognizedKeys { keys });
    issue.message = message(&[node.error.as_ref()], value.unwrap_or(&UNDEFINED));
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

#[inline(never)]
fn run_record(node: &Node, record: &Record<'_>, payload: &mut Payload<'_>) {
    let input = match payload.value.as_deref() {
        Some(value @ Value::Object(input)) if Exotic::of(value).is_none() => input,
        _ => {
            payload.refuse_type(node, "record");
            return;
        }
    };
    let mut out = Map::with_capacity(input.len());
    let mut unknown = Vec::new();
    if let Keys::All(keys) = record.keys {
        for key in keys {
            if let Some(as_key) = record.key(key, &mut unknown, &mut payload.issues) {
                record.read(&property(Some(key)), as_key, input, &mut out, &mut payload.issues);
            }
        }
        let others = input
            .keys()
            .filter(|key| !keys.iter().any(|known| property(Some(known)) == **key));
        unknown.extend(others.cloned());
    } else {
        for name in input.keys().filter(|name| *name != "__proto__") {
            let key = Value::String(name.clone());
            if let Some(as_key) = record.key(&key, &mut unknown, &mut payload.issues) {
                record.read(name, as_key, input, &mut out, &mut payload.issues);
            } else if matches!(record.keys, Keys::Loose) {
                out.insert(name.clone(), input[name].clone());
            }
        }
    }
    refuse_keys(node, unknown, payload.value.as_deref(), &mut payload.issues);
    json::order_index_keys(&mut out);
    payload.value = Some(Cow::Owned(Value::Object(out)));
}

impl Record<'_> {
    /// The key that the key's schema makes of one, or an issue.
    #[inline(never)]
    fn key(&self, key: &Value, unknown: &mut Vec<String>, issues: &mut Vec<RawIssue>) -> Option<String> {
        let mut payload = Payload::new(Some(key));
        run(self.key, &mut payload);
        if !payload.issues.is_empty()
            && let Value::String(name) = key
            && NUMERIC.test(name)
            && let Ok(number) = name.parse::<f64>()
        {
            // A name that is a number can stand for the number.
            let number = json::number(number);
            let mut retry = Payload::new(Some(&number));
            run(self.key, &mut retry);
            if retry.issues.is_empty() {
                return Some(property(retry.value.as_deref()));
            }
        }
        if payload.issues.is_empty() {
            return Some(property(payload.value.as_deref()));
        }
        match self.keys {
            Keys::Loose => return None,
            Keys::Known => {
                unknown.push(property(Some(key)));
                return None;
            }
            Keys::Any | Keys::All(_) => {}
        }
        let mut issue = RawIssue::new(Detail::InvalidKey { issues: payload.issues });
        issue.message = message(&[self.node.error.as_ref()], key);
        issue.path.push(Segment::Key(property(Some(key))));
        issues.push(issue);
        None
    }

    #[inline(never)]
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
        let mut part = Payload::new(defined(input.get(name)));
        run(self.of, &mut part);
        if !part.issues.is_empty() {
            move_issues(&mut part, &Segment::from(name), issues);
        }
        if let Some(value) = part.value {
            out.insert(key, value.into_owned());
        }
    }
}

static NUMERIC: LazyLock<&RegExp> = LazyLock::new(|| orrery_js::regexp!(r"^-?\d+(?:\.\d+)?$"));

#[inline(never)]
fn run_union(node: &Node, options: &[Schema], payload: &mut Payload<'_>) {
    if let [only] = options {
        run(only, payload);
        return;
    }
    // An option reads the value where it is. One that was made on the way is copied out at the end.
    match payload.value.take() {
        None => try_options(node, options, None, payload),
        Some(Cow::Borrowed(value)) => try_options(node, options, Some(value), payload),
        Some(Cow::Owned(value)) => {
            let mut inner = Payload {
                value: None,
                issues: std::mem::take(&mut payload.issues),
                aborted: payload.aborted,
            };
            try_options(node, options, Some(&value), &mut inner);
            payload.issues = inner.issues;
            payload.aborted = inner.aborted;
            payload.value = inner.value.map(|value| Cow::Owned(value.into_owned()));
        }
    }
}

#[inline(never)]
fn try_options<'v>(node: &Node, options: &[Schema], value: Option<&'v Value>, payload: &mut Payload<'v>) {
    let mut failed = Vec::new();
    for option in options {
        let mut result = Payload::new(value);
        run(option, &mut result);
        if result.issues.is_empty() {
            *payload = result;
            return;
        }
        failed.push(result);
    }
    refuse_union(node, value, failed, payload);
}

#[inline(never)]
fn refuse_union<'v>(node: &Node, value: Option<&'v Value>, mut failed: Vec<Payload<'v>>, payload: &mut Payload<'v>) {
    // One option that found nothing worse than a failed refinement is the one that was meant.
    let mut close = failed.iter().enumerate().filter(|(_, result)| !result.is_aborted());
    if let (Some((at, _)), None) = (close.next(), close.next()) {
        *payload = failed.swap_remove(at);
        return;
    }
    payload.value = value.map(Cow::Borrowed);
    let errors = failed.into_iter().map(|result| result.issues).collect();
    payload.refuse(node, Detail::InvalidUnion { errors });
}

#[inline(never)]
fn run_one_of(node: &Node, options: &[Schema], payload: &mut Payload<'_>) {
    if let [only] = options {
        run(only, payload);
        return;
    }
    let mut matches = Vec::new();
    let mut errors = Vec::new();
    let mut found = None;
    for (at, option) in options.iter().enumerate() {
        let mut result = Payload::new(payload.value.as_deref());
        run(option, &mut result);
        if result.issues.is_empty() {
            matches.push(at);
            found = result.value.map(Cow::into_owned);
        }
        errors.push(result.issues);
    }
    match matches.len() {
        0 => payload.refuse(node, Detail::InvalidUnion { errors }),
        1 => payload.value = found.map(Cow::Owned),
        _ => payload.refuse(node, Detail::SeveralOptions { matches }),
    }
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

#[inline(never)]
fn run_both(sides: [&Schema; 2], payload: &mut Payload<'_>) {
    let mut strays = Strays::default();
    let mut values = [None, None];
    for (side, of) in sides.into_iter().enumerate() {
        let mut part = Payload::new(payload.value.as_deref());
        run(of, &mut part);
        for issue in part.issues {
            payload.issues.extend(strays.take(issue, side));
        }
        values[side] = part.value.map(Cow::into_owned);
    }
    strays.finish(&mut payload.issues);
    let [left, right] = values;
    match merge(left, right, &mut Vec::new()) {
        Ok(merged) => payload.value = merged.map(Cow::Owned),
        // Zod throws here if there are no other issues: the two schemas made different values.
        Err(path) if !payload.is_aborted() => {
            let path = json::stringify(&path);
            let message = format!("Unmergable intersection. Error path: {path}");
            payload.issues.push(RawIssue::custom(message));
        }
        Err(_) => {}
    }
}

/// `mergeValues`: one value from two that are the same where both have something.
fn merge(a: Option<Value>, b: Option<Value>, path: &mut Vec<Segment>) -> Result<Option<Value>, Vec<Segment>> {
    match (a, b) {
        (Some(Value::Object(mut a)), Some(Value::Object(b))) => {
            // The same object on both sides, which neither schema looked into, stays as it is.
            if a.contains_key("__proto__") && a == b {
                return Ok(Some(Value::Object(a)));
            }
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

#[inline(never)]
fn run_tuple(node: &Node, items: &[Schema], rest: Option<&Schema>, payload: &mut Payload<'_>) {
    let Some(Value::Array(input)) = payload.value.as_deref() else {
        payload.refuse_type(node, "tuple");
        return;
    };
    // Past these, every item can be absent from the input, and from the result.
    let after = |keeps: fn(&Node) -> bool| {
        let last = items.iter().rposition(|item| keeps(item.node()));
        last.map_or(0, |at| at + 1)
    };
    let needed = after(|node| node.absent == Absent::Refused);
    let kept = after(|node| !node.optional);
    let length = input.len();
    let size = |too_big, limit: usize| Detail::Size {
        origin: "array",
        origin_last: true,
        too_big,
        limit: Value::from(limit),
        inclusive: true,
        exact: false,
    };
    if rest.is_none() && length < needed {
        payload.refuse(node, size(false, needed));
        payload.value = Some(Cow::Owned(Value::Array(Vec::new())));
        return;
    }
    let mut out: Vec<Option<Value>> = Vec::with_capacity(items.len());
    let mut issues = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let can_end = index >= length && index >= kept;
        if can_end && item.node().absent == Absent::Allowed {
            break;
        }
        let mut part = Payload::new(defined(input.get(index)));
        run(item, &mut part);
        if !part.issues.is_empty() {
            if can_end {
                break;
            }
            move_issues(&mut part, &Segment::Index(index), &mut issues);
        }
        out.push(part.value.map(Cow::into_owned));
    }
    while out.len() > length && items[out.len() - 1].node().optional && out.last() == Some(&None) {
        out.pop();
    }
    match rest {
        None if length > items.len() => payload.refuse(node, size(true, items.len())),
        None => {}
        Some(rest) => {
            let mut others = Vec::new();
            for (index, item) in input.iter().enumerate().skip(items.len()) {
                let mut part = Payload::new(defined(Some(item)));
                run(rest, &mut part);
                move_issues(&mut part, &Segment::Index(index), &mut others);
                out.push(part.value.map(Cow::into_owned));
            }
            payload.issues.append(&mut others);
        }
    }
    payload.issues.append(&mut issues);
    let out = out.into_iter().map(|value| value.unwrap_or_else(|| UNDEFINED.clone()));
    payload.value = Some(Cow::Owned(Value::Array(out.collect())));
}

#[inline(never)]
fn run_transform(node: &Node, call: &Call, payload: &mut Payload<'_>) {
    let Some(Body::Transform(transform)) = call.body() else {
        payload.issues.push(call.unwritten());
        return;
    };
    let input = payload.seen().clone();
    let value = payload.value.take().map_or_else(|| UNDEFINED.clone(), Cow::into_owned);
    let mut ctx = RefineCtx::with(&call.given, None);
    let value = transform(value, &mut ctx);
    add_issues(ctx, &[node.error.as_ref()], &input, &mut payload.issues);
    payload.value = Some(value)
        .filter(|value| defined(Some(value)).is_some())
        .map(Cow::Owned);
}

/// Moves the issues of a function, and gives a message to those it left without.
fn add_issues(ctx: RefineCtx, messages: &[Option<&Message>], input: &Value, issues: &mut Vec<RawIssue>) {
    issues.extend(ctx.issues.into_iter().map(|mut issue| {
        issue.message = issue.message.or_else(|| message(messages, input));
        issue
    }));
}

#[inline(never)]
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
            Some((to_number(own), false))
        }
        _ => None,
    }
}

/// `Number(value)`
fn to_number(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(value) => f64::from(u8::from(*value)),
        Value::Number(value) => value.as_f64().unwrap_or(f64::NAN),
        Value::String(value) => number::from_string(value),
        // A list goes by its text, so one item stands for itself.
        Value::Array(items) => match items.as_slice() {
            [] => 0.0,
            [Value::Bool(_)] => f64::NAN,
            [one] => to_number(one),
            _ => f64::NAN,
        },
        Value::Object(_) => f64::NAN,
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
                    code_first: false,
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
        Rule::MultipleOf(divisor) => {
            let value = payload.seen().as_f64().unwrap_or(f64::NAN);
            (!is_multiple(value, *divisor)).then(|| Detail::NotMultiple {
                divisor: json::number(*divisor),
            })
        }
        Rule::Format(format) => formats::refused(*format, payload.seen().as_str().unwrap_or_default())
            .map(|format| Detail::InvalidText { format }),
        Rule::Keys { names, patterns } => {
            let keys = payload.seen().as_object().into_iter().flat_map(Map::keys);
            let known = |key: &str| names.iter().any(|name| name == key) || patterns.iter().any(|one| one.test(key));
            let keys: Vec<_> = keys.filter(|key| !known(key)).cloned().collect();
            if !keys.is_empty() {
                payload.refuse(node, Detail::UnrecognizedKeys { keys });
            }
            return;
        }
        Rule::Properties { min, max, names } => {
            let found = check_properties(payload.value.as_deref(), *min, *max, names.as_ref());
            payload.issues.extend(found);
            return;
        }
        Rule::Items {
            unique,
            contains,
            min,
            max,
        } => {
            let Value::Array(items) = payload.seen() else { return };
            let mut found = Vec::new();
            if *unique {
                find_repeated(items, &mut found);
            }
            if let Some(of) = contains {
                count_matching(items, of, *min, *max, &mut found);
            }
            payload.issues.extend(found);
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

/// `util.floatSafeRemainder(value, divisor) === 0`
fn is_multiple(value: f64, divisor: f64) -> bool {
    let ratio = value / divisor;
    let off = (ratio - number::round(ratio)).abs();
    // Neither is so for a divisor of zero, whose ratio is not a number that ends.
    off < 4.0 * f64::EPSILON * ratio.abs().max(1.0) || off == 0.0
}

fn check_properties(
    value: Option<&Value>,
    min: Option<f64>,
    max: Option<f64>,
    names: Option<&Schema>,
) -> Vec<RawIssue> {
    let mut found = Vec::new();
    let Some(map) = value
        .filter(|value| Exotic::of(value).is_none())
        .and_then(Value::as_object)
    else {
        return found;
    };
    let count = map.len() as f64;
    let limits = [
        (false, min.filter(|min| count < *min)),
        (true, max.filter(|max| count > *max)),
    ];
    for (too_big, limit) in limits {
        if let Some(limit) = limit {
            let limit = json::number(limit);
            found.push(RawIssue::new(Detail::Properties { too_big, limit }));
        }
    }
    for key in names.into_iter().flat_map(|_| map.keys()) {
        let name = Value::String(key.clone());
        let mut payload = Payload::new(Some(&name));
        names.into_iter().for_each(|names| run(names, &mut payload));
        if !payload.issues.is_empty() {
            let mut issue = RawIssue::new(Detail::InvalidKey { issues: payload.issues });
            issue.path.push(Segment::from(key));
            found.push(issue);
        }
    }
    found.iter_mut().for_each(|issue| issue.go_on = Some(true));
    found
}

fn custom_first(message: String, path: Vec<Segment>) -> RawIssue {
    let detail = Detail::Custom {
        message_first: true,
        params: None,
    };
    RawIssue {
        path,
        message: Some(message),
        go_on: Some(true),
        ..RawIssue::new(detail)
    }
}

fn find_repeated(items: &[Value], found: &mut Vec<RawIssue>) {
    let mut first = std::collections::HashMap::new();
    for (index, item) in items.iter().enumerate() {
        match first.entry(canonical(item)) {
            std::collections::hash_map::Entry::Vacant(place) => {
                place.insert(index);
            }
            std::collections::hash_map::Entry::Occupied(place) => {
                let message = format!(
                    "Array items must be unique: element at index {index} duplicates the one at index {}",
                    place.get()
                );
                found.push(custom_first(message, vec![Segment::Index(index)]));
            }
        }
    }
}

/// A text that two values share only if JSON Schema calls them equal: the order of keys does not count.
fn canonical(value: &Value) -> String {
    match value {
        Value::Array(items) => format!("[{}]", items.iter().map(canonical).collect::<Vec<_>>().join(",")),
        Value::Object(map) => {
            let mut parts: Vec<_> = map
                .iter()
                .map(|(key, value)| format!("{}:{}", json::quote(key), canonical(value)))
                .collect();
            parts.sort_unstable();
            format!("{{{}}}", parts.join(","))
        }
        // `-0` and `0` are one number, and so are `1` and `1.0`.
        Value::Number(n) => number::to_string(n.as_f64().unwrap_or(f64::NAN)),
        other => json::stringify(other),
    }
}

fn count_matching(items: &[Value], of: &Schema, min: Option<f64>, max: Option<f64>, found: &mut Vec<RawIssue>) {
    let elements = |count: f64| if count == 1.0 { "element" } else { "elements" };
    let min = min.unwrap_or(1.0);
    let ceiling = max.map_or(f64::INFINITY, |max| max + 1.0);
    let mut matches = 0.0;
    for item in items {
        if of.accepts(item) {
            matches += 1.0;
            if matches >= ceiling {
                break;
            }
        }
    }
    let text = number::to_string;
    if matches < min {
        let message = format!(
            "Array must contain at least {} matching {}; found {}",
            text(min),
            elements(min),
            text(matches)
        );
        found.push(custom_first(message, Vec::new()));
    }
    if let Some(max) = max.filter(|max| matches > *max) {
        let message = format!("Array must contain at most {} matching {}", text(max), elements(max));
        found.push(custom_first(message, Vec::new()));
    }
}

fn failed_size(value: &Value, min: Option<f64>, max: Option<f64>) -> Option<Detail<RawIssue>> {
    let (units, is_text) = length(value)?;
    let mut length = units;
    let limit = max.or(min)?;
    // A character is one or two units, so most text need not be counted.
    if is_text && let Some(text) = value.as_str() {
        let count = match (min, max) {
            (Some(min), None) => units >= min && units < min * 2.0,
            _ => units > max.unwrap_or_default() || min == max,
        };
        if count {
            length = string::code_point_len(text) as f64;
        }
    }
    let fits = match (min, max) {
        (Some(_), Some(_)) => length == limit,
        (Some(_), None) => length >= limit,
        _ => length <= limit,
    };
    let exact = min.is_some() && max.is_some();
    (!fits).then(|| Detail::Size {
        origin: match value {
            Value::Array(_) => "array",
            Value::String(_) => "string",
            _ => "unknown",
        },
        origin_last: false,
        too_big: if exact { length > limit } else { max.is_some() },
        limit: json::number(limit),
        inclusive: true,
        exact,
    })
}

fn number_size(too_big: bool, limit: f64, inclusive: bool) -> Detail<RawIssue> {
    Detail::Size {
        origin: "number",
        origin_last: false,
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
