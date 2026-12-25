//! `z.fromJSONSchema`: a schema of the JSON Schema that a workflow's author wrote.
//!
//! What Zod 4.6 refuses is refused with its words, and what it takes no notice of is let through.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};

use indexmap::IndexSet;
use orrery_base::OrreryError;
use orrery_js::json::{self, Map, Value};
use orrery_js::regexp::RegExp;

use crate::formats::{self, is_truthy};
use crate::graph::{Absent, Keys, Kind, Later, Node, Object, Rest, Rule, Schema};
use crate::issue::plain;

type Made = Result<Schema, OrreryError>;

/// What became of the schemas that refer to themselves, by their text. They are never freed, so each is made once.
static KEPT: LazyLock<Mutex<HashMap<String, Result<Schema, String>>>> = LazyLock::new(Mutex::default);

/// `z.fromJSONSchema(schema)`
///
/// An error is what Zod throws. One case is stricter: a schema that is itself without anything in between,
/// such as `$defs: { a: { $ref: "#/$defs/a" } }`, overflows Zod's stack when it reads a value, and is refused here.
pub fn from_json_schema(schema: &Value) -> Made {
    match schema {
        Value::Bool(any) => return Ok(always(*any)),
        Value::Null => return Err(no_property("null", "$schema")),
        _ => {}
    }
    let text = json::stringify(schema);
    let kept = || KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(made) = kept().get(&text) {
        return made.clone().map_err(OrreryError::plain);
    }
    let keyword = match schema.get("$schema").and_then(Value::as_str) {
        Some("http://json-schema.org/draft-07/schema#" | "http://json-schema.org/draft-04/schema#") => "definitions",
        _ => "$defs",
    };
    let mut known = HashMap::new();
    loop {
        let mut reader = Reader {
            root: schema,
            keyword,
            defs: truthy(schema, "$defs").or_else(|| truthy(schema, "definitions")),
            made: HashMap::new(),
            open: HashMap::new(),
            used: HashMap::new(),
            known: &known,
        };
        let mut made = reader.schema(schema);
        let used = reader.used;
        if used.is_empty() {
            return made;
        }
        let mut places = used.values().cloned().map(Schema::later);
        if places.any(|place| holds_only_itself(&place, &mut Vec::new())) {
            made = made.and(Err(OrreryError::plain("Maximum call stack size exceeded")));
        }
        if made.is_err() || !learn(&mut known, used) {
            kept().insert(text, made.clone().map_err(|error| error.message().to_owned()));
            return made;
        }
    }
}

/// Whether a schema's property can be absent, and stay so.
type Absence = (Absent, bool);

/// Adds what the schemas in `used` turned out to be. Tells whether that is more than was known.
fn learn(known: &mut HashMap<String, Absence>, used: HashMap<String, Later>) -> bool {
    let mut more = false;
    for (name, place) in used {
        let schema = Schema::later(place);
        let node = schema.node();
        let before = known.entry(name).or_insert((Absent::Refused, false));
        let now = (before.0.max(node.absent), before.1 || node.optional);
        more |= now != *before;
        *before = now;
    }
    more
}

/// Whether reading a value with a schema starts by reading the same value with the same schema.
fn holds_only_itself(schema: &Schema, path: &mut Vec<*const std::sync::OnceLock<Schema>>) -> bool {
    crate::with_stack(|| holds_itself_here(schema, path))
}

fn holds_itself_here(schema: &Schema, path: &mut Vec<*const std::sync::OnceLock<Schema>>) -> bool {
    if let Some(place) = schema.place() {
        let at = std::sync::Arc::as_ptr(place);
        if path.contains(&at) {
            return true;
        }
        path.push(at);
    }
    let found = match &schema.node().kind {
        Kind::Lazy(of) | Kind::Optional(of) | Kind::Nullable(of) | Kind::Default { of, .. } => {
            holds_only_itself(of, path)
        }
        Kind::Both(a, b) | Kind::Pipe(a, b) => holds_only_itself(a, path) || holds_only_itself(b, path),
        Kind::Union(of) | Kind::OneOf(of) => of.iter().any(|of| holds_only_itself(of, path)),
        _ => false,
    };
    if schema.place().is_some() {
        path.pop();
    }
    found
}

struct Reader<'a> {
    root: &'a Value,
    /// Where this version of JSON Schema has its definitions.
    keyword: &'static str,
    defs: Option<&'a Value>,
    made: HashMap<String, Schema>,
    /// The references on the way to where the reader is.
    open: HashMap<String, Later>,
    /// Those that a schema refers to from inside itself.
    used: HashMap<String, Later>,
    /// What the time before told about those. It is asked of a schema while there is none yet.
    known: &'a HashMap<String, Absence>,
}

fn always(any: bool) -> Schema {
    Schema::build(Node::new(if any { Kind::Unknown } else { Kind::Never }))
}

fn build(kind: Kind) -> Schema {
    Schema::build(Node::new(kind))
}

/// A `TypeError` of JavaScript's.
fn no_property(of: &str, name: &str) -> OrreryError {
    OrreryError::plain(format!("Cannot read properties of {of} (reading '{name}')"))
}

fn truthy<'v>(schema: &'v Value, key: &str) -> Option<&'v Value> {
    schema.get(key).filter(|value| is_truthy(value))
}

fn list<'v>(schema: &'v Value, key: &str) -> Option<&'v Vec<Value>> {
    schema.get(key).and_then(Value::as_array)
}

fn number(schema: &Value, key: &str) -> Option<f64> {
    schema.get(key).and_then(Value::as_f64)
}

/// `Object.entries(value)`
fn entries(value: Option<&Value>) -> Vec<(String, &Value)> {
    match value {
        Some(Value::Object(map)) => map.iter().map(|(key, value)| (key.clone(), value)).collect(),
        Some(Value::Array(items)) => items
            .iter()
            .enumerate()
            .map(|(at, item)| (at.to_string(), item))
            .collect(),
        _ => Vec::new(),
    }
}

fn pattern(value: &Value) -> Result<RegExp, OrreryError> {
    RegExp::new(&plain(value), "").map_err(|error| OrreryError::plain(error.message))
}

/// The limits that `minLength`, `maxLength`, `minItems` and `maxItems` stand for.
fn length_limits(schema: &Value, min: &str, max: &str) -> Vec<Rule> {
    let min = number(schema, min).map(|min| Rule::MinLength(min.max(0.0).ceil() as u64));
    let max = number(schema, max).map(|max| Rule::MaxLength(max.max(0.0) as u64));
    min.into_iter().chain(max).collect()
}

impl Reader<'_> {
    /// `convertSchema`
    fn schema(&mut self, schema: &Value) -> Made {
        crate::with_stack(|| self.schema_here(schema))
    }

    fn schema_here(&mut self, schema: &Value) -> Made {
        match schema {
            Value::Bool(any) => return Ok(always(*any)),
            Value::Null => return Err(no_property("null", "not")),
            Value::String(_) | Value::Number(_) => {
                return Err(OrreryError::plain(format!(
                    "Cannot use 'in' operator to search for '$id' in {}",
                    plain(schema)
                )));
            }
            Value::Array(_) | Value::Object(_) => {}
        }
        let mut made = self.base(schema)?;
        let has_type =
            truthy(schema, "type").is_some() || schema.get("enum").is_some() || schema.get("const").is_some();
        let kinds: [(_, fn(Vec<Schema>) -> Kind); 2] = [("anyOf", Kind::Union), ("oneOf", Kind::OneOf)];
        for (key, kind) in kinds {
            if let Some(options) = list(schema, key) {
                let options: Result<Vec<_>, _> = options.iter().map(|option| self.schema(option)).collect();
                let union = build(kind(options?));
                made = if has_type {
                    build(Kind::Both(made, union))
                } else {
                    union
                };
            }
        }
        if let Some(all) = list(schema, "allOf") {
            let mut all = all.iter();
            if !has_type {
                made = all
                    .next()
                    .map_or_else(|| Ok(always(true)), |first| self.schema(first))?;
            }
            for other in all {
                made = build(Kind::Both(made, self.schema(other)?));
            }
        }
        if let Some(value) = schema.get("default") {
            let value = value.clone();
            made = build(Kind::Default { of: made, value });
        }
        if let Some(text) = truthy(schema, "description").and_then(Value::as_str) {
            made = Schema::build(made.node().clone().describe(text));
        }
        Ok(made)
    }

    /// `convertBaseSchema`: without the keywords that put schemas together.
    fn base(&mut self, schema: &Value) -> Made {
        let has = |key: &str| schema.get(key).is_some();
        let refused = |text: &str| Err(OrreryError::plain(text));
        match schema.get("not") {
            None => {}
            // `Object.keys` of a list or of null: the first has none if it is empty, and the second throws.
            Some(Value::Object(not)) if not.is_empty() => return Ok(always(false)),
            Some(Value::Array(not)) if not.is_empty() => return Ok(always(false)),
            Some(Value::Null) => return refused("Cannot convert undefined or null to object"),
            Some(_) => return refused("not is not supported in Zod (except { not: {} } for never)"),
        }
        if has("unevaluatedItems") {
            return refused("unevaluatedItems is not supported");
        }
        if has("unevaluatedProperties") {
            return refused("unevaluatedProperties is not supported");
        }
        if has("if") || has("then") || has("else") {
            return refused("Conditional schemas (if/then/else) are not supported");
        }
        if has("dependentSchemas") || has("dependentRequired") {
            return refused("dependentSchemas and dependentRequired are not supported");
        }
        if let Some(reference) = truthy(schema, "$ref") {
            return self.reference(reference);
        }
        if let Some(values) = schema.get("enum") {
            return one_of_values(values);
        }
        if let Some(value) = schema.get("const") {
            return Ok(literal(value));
        }
        let Some(name) = schema.get("type").filter(|name| is_truthy(name)) else {
            return Ok(always(true));
        };
        if let Value::Array(names) = name {
            let mut options = Vec::with_capacity(names.len());
            for name in names {
                let mut one = schema.clone();
                one["type"] = name.clone();
                options.push(self.base(&one)?);
            }
            return Ok(match options.len() {
                0 => always(false),
                1 => options.remove(0),
                _ => build(Kind::Union(options)),
            });
        }
        match name.as_str() {
            Some("string") => string(schema),
            Some(name @ ("number" | "integer")) => Ok(numbers(schema, name == "integer")),
            Some("boolean") => Ok(build(Kind::Boolean)),
            Some("null") => Ok(build(Kind::Null)),
            Some("object") => self.object(schema),
            Some("array") => self.array(schema),
            _ => Err(OrreryError::plain(format!("Unsupported type: {}", plain(name)))),
        }
    }

    fn reference(&mut self, reference: &Value) -> Made {
        let Some(name) = reference.as_str() else {
            return Err(OrreryError::plain("ref.startsWith is not a function"));
        };
        if let Some(made) = self.made.get(name) {
            return Ok(made.clone());
        }
        if let Some(place) = self.open.get(name) {
            self.used.insert(name.to_owned(), place.clone());
            let mut node = Node::new(Kind::Lazy(Schema::later(place.clone())));
            if let Some(known) = self.known.get(name) {
                (node.absent, node.optional) = *known;
            }
            return Ok(Schema::build(node));
        }
        let place = Later::default();
        self.open.insert(name.to_owned(), place.clone());
        let found = self.resolve(name)?.clone();
        let made = self.schema(&found)?;
        // The place is new, so nothing is there.
        let _ = place.set(made.clone());
        self.open.remove(name);
        self.made.insert(name.to_owned(), made.clone());
        Ok(made)
    }

    fn resolve(&self, name: &str) -> Result<&Value, OrreryError> {
        let Some(path) = name.strip_prefix('#') else {
            return Err(OrreryError::plain(
                "External $ref is not supported, only local refs (#/...) are allowed",
            ));
        };
        let mut path = path.split('/').filter(|part| !part.is_empty());
        let Some(first) = path.next() else {
            return Ok(self.root);
        };
        let key = path.next().map(|key| key.replace("~1", "/").replace("~0", "~"));
        let found = key.filter(|_| first == self.keyword);
        let found = found.and_then(|key| self.defs.and_then(|defs| truthy(defs, &key)));
        found.ok_or_else(|| OrreryError::plain(format!("Reference not found: {name}")))
    }

    fn object(&mut self, schema: &Value) -> Made {
        let required = required(schema)?;
        let others = schema.get("additionalProperties");
        let rest = match others {
            Some(others @ (Value::Null | Value::Array(_) | Value::Object(_))) => Some(self.schema(others)?),
            _ => None,
        };
        let mut shape = Vec::new();
        for (key, of) in entries(truthy(schema, "properties")) {
            let of = self.schema(of)?;
            let of = if required.contains(&key) {
                of
            } else {
                build(Kind::Optional(of))
            };
            shape.push((key, of));
        }
        let closed = others == Some(&Value::Bool(false));
        let made = match truthy(schema, "patternProperties") {
            Some(patterns) => self.patterns(shape, patterns, closed)?,
            None => {
                let rest = match rest {
                    _ if closed => Rest::Refused,
                    Some(rest) if matches!(rest.node().kind, Kind::Never) => Rest::Refused,
                    Some(rest) => Rest::Read(rest),
                    None => Rest::Read(always(true)),
                };
                build(Kind::Object(Object::new(shape, rest)))
            }
        };
        let names = match schema.get("propertyNames") {
            None | Some(Value::Bool(true)) => None,
            Some(Value::Null) => return Err(no_property("null", "type")),
            Some(Value::Object(names)) if !names.contains_key("type") => {
                let mut of = Map::from_iter([("type".to_owned(), "string".into())]);
                of.extend(names.clone());
                Some(self.schema(&of.into())?)
            }
            Some(names) => Some(self.schema(names)?),
        };
        let (min, max) = (number(schema, "minProperties"), number(schema, "maxProperties"));
        if names.is_none() && min.is_none() && max.is_none() {
            return Ok(made);
        }
        Ok(guarded(Rule::Properties { min, max, names }, made))
    }

    /// An object with `patternProperties`: each pattern is a record that lets other keys through.
    fn patterns(&mut self, shape: Vec<(String, Schema)>, patterns: &Value, closed: bool) -> Made {
        let names: Vec<_> = shape.iter().map(|(name, _)| name.clone()).collect();
        let mut parts = Vec::new();
        if !shape.is_empty() {
            parts.push(build(Kind::Object(Object::new(shape, Rest::Read(always(true))))));
        }
        let mut known = Vec::new();
        for (text, of) in entries(Some(patterns)) {
            let value = self.schema(of)?;
            let regexp = pattern(&text.into())?;
            known.push(regexp.clone());
            let format = "regex".to_owned();
            parts.push(build(Kind::Record {
                key: Schema::build(Node::new(Kind::String).with_checks([Rule::Pattern { format, regexp }])),
                value,
                keys: Keys::Loose,
            }));
        }
        let made = parts.into_iter().reduce(|all, part| build(Kind::Both(all, part)));
        let made = made.unwrap_or_else(|| build(Kind::Object(Object::new(Vec::new(), Rest::Read(always(true))))));
        if !closed {
            return Ok(made);
        }
        let only = Rule::Keys { names, patterns: known };
        Ok(Schema::build(made.node().clone().with_checks([only])))
    }

    fn array(&mut self, schema: &Value) -> Made {
        let items = schema.get("items");
        let made = if let Some(first) = list(schema, "prefixItems") {
            // The older way to write a tuple means nothing beside this one.
            let rest = if items.is_some_and(Value::is_array) {
                Some(&Value::Bool(false))
            } else {
                items
            };
            self.tuple(schema, first, rest)?
        } else if let Some(Value::Array(first)) = items {
            self.tuple(schema, first, schema.get("additionalItems"))?
        } else if let Some(items) = items {
            let of = self.schema(items)?;
            Schema::build(Node::new(Kind::Array(of)).with_checks(length_limits(schema, "minItems", "maxItems")))
        } else {
            build(Kind::Array(always(true)))
        };
        let unique = schema.get("uniqueItems") == Some(&Value::Bool(true));
        let contains = schema.get("contains").map(|of| self.schema(of)).transpose()?;
        if !unique && contains.is_none() {
            return Ok(made);
        }
        let rule = Rule::Items {
            unique,
            contains,
            min: number(schema, "minContains"),
            max: number(schema, "maxContains"),
        };
        Ok(guarded(rule, made))
    }

    fn tuple(&mut self, schema: &Value, first: &[Value], rest: Option<&Value>) -> Made {
        let min = number(schema, "minItems").unwrap_or_default();
        let mut items = Vec::with_capacity(first.len());
        for (at, item) in first.iter().enumerate() {
            let of = self.schema(item)?;
            items.push(if (at as f64) < min {
                of
            } else {
                build(Kind::Optional(of))
            });
        }
        let rest = match rest {
            Some(Value::Bool(false)) => None,
            None => Some(always(true)),
            Some(rest) => Some(self.schema(rest)?),
        };
        let node = Node::new(Kind::Tuple { items, rest });
        Ok(Schema::build(
            node.with_checks(length_limits(schema, "minItems", "maxItems")),
        ))
    }
}

/// A schema behind a check of the value as it came in.
fn guarded(rule: Rule, of: Schema) -> Schema {
    let mut guard = Node::new(Kind::Unknown).with_checks([rule]);
    // It is a transform to Zod, and a transform lets a property be absent.
    guard.absent = Absent::Allowed;
    build(Kind::Pipe(Schema::build(guard), of))
}

/// `new Set(schema.required || [])`
fn required(schema: &Value) -> Result<IndexSet<String>, OrreryError> {
    match truthy(schema, "required") {
        None => Ok(IndexSet::new()),
        Some(Value::Array(names)) => Ok(names.iter().filter_map(Value::as_str).map(str::to_owned).collect()),
        Some(Value::String(names)) => Ok(names.chars().map(String::from).collect()),
        Some(other) => {
            let what = match other {
                Value::Bool(_) => "boolean true".to_owned(),
                Value::Number(_) => format!("number {}", plain(other)),
                _ => "object".to_owned(),
            };
            Err(OrreryError::plain(format!(
                "{what} is not iterable (cannot read property Symbol(Symbol.iterator))"
            )))
        }
    }
}

/// `z.literal(value)`: a list is several values to it, and any of them fits.
fn literal(value: &Value) -> Schema {
    build(Kind::Literal(match value {
        Value::Array(values) => values.clone(),
        value => vec![value.clone()],
    }))
}

fn one_of_values(values: &Value) -> Made {
    let Value::Array(values) = values else {
        return Err(match values {
            Value::Null => no_property("null", "length"),
            _ => OrreryError::plain("enumValues.every is not a function"),
        });
    };
    Ok(match values.as_slice() {
        [] => always(false),
        [one] => literal(one),
        all if all.iter().all(Value::is_string) => {
            // The keys of an object: each once, and those that are an index first.
            let names = all.iter().filter_map(Value::as_str);
            let mut names: Map<_, _> = names.map(|name| (name.to_owned(), Value::Null)).collect();
            json::order_index_keys(&mut names);
            build(Kind::Enum(names.into_iter().map(|(name, _)| name.into()).collect()))
        }
        all => build(Kind::Union(all.iter().map(literal).collect())),
    })
}

fn string(schema: &Value) -> Made {
    let format = schema.get("format").and_then(Value::as_str);
    let mut checks: Vec<_> = format.and_then(formats::of_json_schema).into_iter().collect();
    checks.extend(length_limits(schema, "minLength", "maxLength"));
    if let Some(text) = truthy(schema, "pattern") {
        checks.push(Rule::Pattern {
            format: "regex".to_owned(),
            regexp: pattern(text)?,
        });
    }
    Ok(Schema::build(Node::new(Kind::String).with_checks(checks)))
}

fn numbers(schema: &Value, whole: bool) -> Schema {
    let is_exclusive = |key: &str| schema.get(key) == Some(&Value::Bool(true));
    let (min, max) = (number(schema, "minimum"), number(schema, "maximum"));
    let mut checks = Vec::new();
    if whole {
        checks.push(Rule::Integer);
    }
    if let Some(limit) = min.filter(|_| !is_exclusive("exclusiveMinimum")) {
        checks.push(Rule::AtLeast { limit, inclusive: true });
    }
    if let Some(limit) = max.filter(|_| !is_exclusive("exclusiveMaximum")) {
        checks.push(Rule::AtMost { limit, inclusive: true });
    }
    let above = number(schema, "exclusiveMinimum").or(min.filter(|_| is_exclusive("exclusiveMinimum")));
    if let Some(limit) = above {
        checks.push(Rule::AtLeast {
            limit,
            inclusive: false,
        });
    }
    let below = number(schema, "exclusiveMaximum").or(max.filter(|_| is_exclusive("exclusiveMaximum")));
    if let Some(limit) = below {
        checks.push(Rule::AtMost {
            limit,
            inclusive: false,
        });
    }
    if let Some(divisor) = number(schema, "multipleOf") {
        checks.push(Rule::MultipleOf(divisor));
    }
    Schema::build(Node::new(Kind::Number).with_checks(checks))
}
