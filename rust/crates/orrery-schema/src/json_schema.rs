//! `z.toJSONSchema`, for the tools that agents and MCP clients are told of.
//!
//! It writes what Zod 4.6 writes for draft 2020-12, key for key, because a client may keep the text or its
//! hash. What JSON Schema has no words for, such as a transform, becomes `{}`: `unrepresentable: "any"`.

use std::collections::{HashMap, HashSet};

use orrery_js::json::{self, Map, Value};
use orrery_js::number;

use crate::graph::{Absent, Format, Keys, Kind, Node, Rest, Rule, Schema};

/// Which side of a schema to describe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Io {
    /// What it accepts.
    Input,
    /// What it gives.
    Output,
}

impl Schema {
    /// `z.toJSONSchema(schema, { io, unrepresentable: "any" })`
    pub fn to_json_schema(&self, io: Io) -> Value {
        let mut writer = Writer {
            io,
            seen: Vec::new(),
            index: HashMap::new(),
        };
        writer.find(self, &mut Vec::new());
        let named = writer.seen.iter_mut().skip(1).filter(|seen| seen.cycle);
        for (at, seen) in named.enumerate() {
            seen.name = Some(format!("__schema{at}"));
        }
        let mut out = Map::new();
        out.insert(
            "$schema".to_owned(),
            "https://json-schema.org/draft/2020-12/schema".into(),
        );
        out.extend(writer.body(self));
        let named = writer
            .seen
            .iter()
            .filter_map(|seen| Some((seen.name.clone()?, &seen.schema)));
        let defs: Map<_, _> = named.map(|(name, schema)| (name, writer.body(schema).into())).collect();
        if !defs.is_empty() {
            out.insert("$defs".to_owned(), defs.into());
        }
        let mut out = Value::Object(out);
        json::normalize(&mut out);
        out
    }
}

struct Writer {
    io: Io,
    /// In the order that Zod meets them, which is the order of their names. The first is the root.
    seen: Vec<Seen>,
    index: HashMap<(usize, u32), usize>,
}

struct Seen {
    schema: Schema,
    /// Whether the schema is inside itself. Then others refer to it.
    cycle: bool,
    name: Option<String>,
}

impl Writer {
    /// Finds the schemas that hold themselves.
    fn find(&mut self, schema: &Schema, path: &mut Vec<usize>) {
        if let Some(&at) = self.index.get(&schema.key()) {
            self.seen[at].cycle |= path.contains(&at);
            return;
        }
        let at = self.seen.len();
        self.index.insert(schema.key(), at);
        self.seen.push(Seen {
            schema: schema.clone(),
            cycle: false,
            name: None,
        });
        path.push(at);
        match &schema.node().kind {
            Kind::Object(object) => {
                object.shape.iter().for_each(|(_, of)| self.find(of, path));
                if let Rest::Read(of) = &object.rest {
                    self.find(of, path);
                }
            }
            Kind::Record { key, value, .. } => {
                self.find(key, path);
                self.find(value, path);
            }
            Kind::Array(of) | Kind::Nullable(of) => self.find(of, path),
            Kind::Union(of) | Kind::OneOf(of) | Kind::Tagged { of, .. } => {
                of.iter().for_each(|of| self.find(of, path));
            }
            Kind::Tuple { items, rest } => items.iter().chain(rest).for_each(|of| self.find(of, path)),
            Kind::Both(left, right) => {
                self.find(left, path);
                self.find(right, path);
            }
            _ => {
                if let Some(of) = self.inner(schema.node()) {
                    self.find(of, path);
                }
            }
        }
        path.pop();
    }

    /// The schema that one takes its keywords from.
    fn inner<'a>(&self, node: &'a Node) -> Option<&'a Schema> {
        match &node.kind {
            Kind::Optional(of) | Kind::NonOptional(of) | Kind::Default { of, .. } | Kind::Lazy(of) => Some(of),
            Kind::Pipe(from, to) => {
                let before = matches!(from.node().kind, Kind::Transform(_));
                Some(if self.io == Io::Input && !before { from } else { to })
            }
            _ => None,
        }
    }

    /// What stands where a schema is used.
    fn of(&self, schema: &Schema) -> Map<String, Value> {
        let at = self.index[&schema.key()];
        let reference = match &self.seen[at].name {
            Some(name) => format!("#/$defs/{name}"),
            None if at == 0 => "#".to_owned(),
            None => return self.body(schema),
        };
        Map::from_iter([("$ref".to_owned(), reference.into())])
    }

    fn body(&self, schema: &Schema) -> Map<String, Value> {
        let node = schema.node();
        let mut out = self.own(schema);
        if let Some(inner) = self.inner(node) {
            let given = self.of(inner);
            if given.contains_key("$ref") {
                out.retain(|key, value| self.keyword(inner, key).as_ref() != Some(value));
            }
            for (key, value) in given {
                out.entry(key).or_insert(value);
            }
        }
        join_types(&mut out);
        join_objects(&mut out);
        out
    }

    /// A keyword of a schema that has its own place, for `description` and `default`.
    fn keyword(&self, schema: &Schema, key: &str) -> Option<Value> {
        let node = schema.node();
        match (key, &node.kind, &node.description) {
            ("description", _, Some(text)) => Some(text.as_str().into()),
            ("default", Kind::Default { value, .. }, _) => Some(value.clone()),
            _ => self.keyword(self.inner(node)?, key),
        }
    }

    /// The keywords that a schema has of itself.
    fn own(&self, schema: &Schema) -> Map<String, Value> {
        let node = schema.node();
        let mut out = Map::new();
        let mut put = |key: &str, value: Value| {
            out.insert(key.to_owned(), value);
        };
        let several = |of: &[Schema]| of.iter().map(|of| Value::Object(self.of(of))).collect::<Vec<_>>();
        match &node.kind {
            Kind::String => write_string(node, put),
            Kind::Number => write_number(node, put),
            Kind::Boolean => put("type", "boolean".into()),
            Kind::Null => put("type", "null".into()),
            Kind::Never => put("not", Map::new().into()),
            Kind::Literal(values) => match values.as_slice() {
                [] => put("not", Map::new().into()),
                [value] => {
                    put("type", type_of(value).into());
                    put("const", value.clone());
                }
                values => write_values(values, &["number", "string", "boolean", "null"], put),
            },
            Kind::Enum(values) if values.is_empty() => put("not", Map::new().into()),
            Kind::Enum(values) => write_values(values, &["number", "string"], put),
            Kind::Array(of) => {
                write_size(node, put);
                out.insert("type".to_owned(), "array".into());
                out.insert("items".to_owned(), self.of(of).into());
            }
            Kind::Object(object) => {
                put("type", "object".into());
                let shape = object.shape.iter();
                let properties: Map<_, _> = shape.map(|(key, of)| (key.clone(), self.of(of).into())).collect();
                put("properties", properties.into());
                let required = object.shape.iter().filter(|(_, of)| self.is_required(of));
                let required: Vec<Value> = required.map(|(key, _)| key.as_str().into()).collect();
                if !required.is_empty() {
                    put("required", required.into());
                }
                match &object.rest {
                    Rest::Read(of) => put("additionalProperties", self.of(of).into()),
                    // Zod drops such a key: it can be there before, and never is after.
                    Rest::Dropped if self.io == Io::Input => {}
                    Rest::Dropped | Rest::Refused => put("additionalProperties", false.into()),
                }
            }
            Kind::Record { key, value, keys } => {
                put("type", "object".into());
                put("propertyNames", self.of(key).into());
                put("additionalProperties", self.of(value).into());
                let omittable = self.io == Io::Input && input_absent(value) != Absent::Refused;
                match keys {
                    Keys::All(keys) if !omittable && !keys.is_empty() => {
                        let keys = keys.iter().map(|key| match key {
                            Value::Number(key) => number::to_string(key.as_f64().unwrap_or_default()).into(),
                            key => key.clone(),
                        });
                        put("required", keys.collect());
                    }
                    _ => {}
                }
            }
            Kind::Union(of) => put("anyOf", several(of).into()),
            Kind::OneOf(of) | Kind::Tagged { of, .. } => put("oneOf", several(of).into()),
            Kind::Both(left, right) => {
                let mut all = Vec::new();
                for side in [left, right] {
                    self.members(side, &mut all);
                }
                put("allOf", all.into());
            }
            Kind::Tuple { items: of, rest } => {
                put("type", "array".into());
                put("prefixItems", several(of).into());
                put(
                    "items",
                    rest.as_ref().map_or_else(|| false.into(), |rest| self.of(rest).into()),
                );
                let needed = |of: &&Schema| match self.io {
                    Io::Input => input_absent(of) == Absent::Refused,
                    Io::Output => !of.node().optional,
                };
                let min = of.iter().rposition(|of| needed(&of)).map_or(0, |at| at + 1);
                if min > 0 {
                    put("minItems", min.into());
                }
                if rest.is_none() {
                    put("maxItems", of.len().into());
                }
                write_size(node, put);
            }
            Kind::Nullable(of) => {
                let null = Map::from_iter([("type".to_owned(), "null".into())]);
                put("anyOf", vec![self.of(of).into(), Value::Object(null)].into());
            }
            Kind::Default { value, .. } => {
                if self.io == Io::Output || !is_transforming(schema, &mut HashSet::new()) {
                    put("default", value.clone());
                }
            }
            Kind::Undefined
            | Kind::Unknown
            | Kind::Custom
            | Kind::Transform(_)
            | Kind::Optional(_)
            | Kind::NonOptional(_)
            | Kind::Pipe(..)
            | Kind::Lazy(_) => {}
        }
        if let Some(text) = &node.description {
            out.insert("description".to_owned(), text.as_str().into());
        }
        out
    }

    fn is_required(&self, field: &Schema) -> bool {
        match self.io {
            Io::Input => input_absent(field) == Absent::Refused,
            Io::Output => !field.node().optional,
        }
    }

    /// The members of an intersection. One that is an intersection and says nothing else gives its own.
    fn members(&self, side: &Schema, into: &mut Vec<Value>) {
        let node = side.node();
        match &node.kind {
            Kind::Both(left, right) if node.description.is_none() => {
                self.members(left, into);
                self.members(right, into);
            }
            _ => into.push(self.of(side).into()),
        }
    }
}

/// Whether what goes in can be left out: a transform before a schema does not make it so.
fn input_absent(schema: &Schema) -> Absent {
    let node = schema.node();
    match &node.kind {
        Kind::Pipe(from, to) if matches!(from.node().kind, Kind::Transform(_)) => input_absent(to),
        _ => node.absent,
    }
}

fn is_transforming(schema: &Schema, seen: &mut HashSet<(usize, u32)>) -> bool {
    if !seen.insert(schema.key()) {
        return false;
    }
    let mut any = |of: &Schema| is_transforming(of, seen);
    match &schema.node().kind {
        Kind::Transform(_) => true,
        Kind::Array(of)
        | Kind::Optional(of)
        | Kind::NonOptional(of)
        | Kind::Nullable(of)
        | Kind::Default { of, .. }
        | Kind::Lazy(of) => any(of),
        Kind::Record { key: a, value: b, .. } | Kind::Both(a, b) | Kind::Pipe(a, b) => any(a) || any(b),
        Kind::Object(object) => object.shape.iter().any(|(_, of)| any(of)),
        Kind::Union(of) | Kind::OneOf(of) | Kind::Tagged { of, .. } => of.iter().any(any),
        Kind::Tuple { items, rest } => items.iter().chain(rest).any(any),
        _ => false,
    }
}

fn type_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        _ => "object",
    }
}

fn write_values(values: &[Value], types: &[&str], mut put: impl FnMut(&str, Value)) {
    if let Some(name) = types
        .iter()
        .find(|name| values.iter().all(|value| type_of(value) == **name))
    {
        put("type", (*name).into());
    }
    put("enum", values.to_vec().into());
}

/// The length that every check together leaves.
fn size(node: &Node) -> (Option<f64>, Option<f64>) {
    let (mut min, mut max) = (None, None);
    for check in &node.checks {
        if let Rule::MinLength(limit) | Rule::Length(limit) = check.rule {
            min = Some(min.map_or(limit, |min: f64| min.max(limit)));
        }
        if let Rule::MaxLength(limit) | Rule::Length(limit) = check.rule {
            max = Some(max.map_or(limit, |max: f64| max.min(limit)));
        }
    }
    (min, max)
}

fn write_size(node: &Node, mut put: impl FnMut(&str, Value)) {
    let (min, max) = size(node);
    if let Some(min) = min {
        put("minItems", json::number(min));
    }
    if let Some(max) = max {
        put("maxItems", json::number(max));
    }
}

/// What a base64 text looks like, as Zod writes it into JSON Schema.
const BASE64: &str = "^$|^(?:[0-9a-zA-Z+/]{4})*(?:(?:[0-9a-zA-Z+/]{2}==)|(?:[0-9a-zA-Z+/]{3}=))?$";

fn write_string(node: &Node, mut put: impl FnMut(&str, Value)) {
    put("type", "string".into());
    let (min, max) = size(node);
    if let Some(min) = min {
        put("minLength", json::number(min));
    }
    if let Some(max) = max {
        put("maxLength", json::number(max));
    }
    let mut format = None;
    let mut encoding = None;
    let mut patterns: Vec<String> = Vec::new();
    for check in &node.checks {
        match &check.rule {
            Rule::Url { .. } => format = Some("uri"),
            Rule::Pattern { format: name, regexp } => {
                format = match name.as_str() {
                    "guid" => Some("uuid"),
                    "datetime" => Some("date-time"),
                    "json_string" => Some("json-string"),
                    "regex" | "time" => None,
                    name => Some(name),
                };
                patterns.push(regexp.source().into_owned());
            }
            Rule::Format(Format::Base64) => {
                format = Some("base64");
                encoding = Some("base64");
                patterns.push(BASE64.to_owned());
            }
            _ => {}
        }
    }
    if let Some(format) = format {
        put("format", format.into());
    }
    if let Some(encoding) = encoding {
        put("contentEncoding", encoding.into());
    }
    match patterns.as_slice() {
        [] => {}
        [pattern] => put("pattern", pattern.as_str().into()),
        patterns => {
            let one =
                |pattern: &String| Value::Object(Map::from_iter([("pattern".to_owned(), pattern.as_str().into())]));
            put("allOf", patterns.iter().map(one).collect());
        }
    }
}

fn write_number(node: &Node, mut put: impl FnMut(&str, Value)) {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    let mut whole = false;
    // Each the strictest of its kind: with the limit itself, and without.
    let [mut min, mut above] = [f64::NEG_INFINITY; 2];
    let [mut max, mut below] = [f64::INFINITY; 2];
    for check in &node.checks {
        match check.rule {
            Rule::Integer => {
                whole = true;
                min = min.max(-SAFE);
                max = max.min(SAFE);
            }
            Rule::AtLeast { limit, inclusive } => {
                let at = if inclusive { &mut min } else { &mut above };
                *at = at.max(limit);
            }
            Rule::AtMost { limit, inclusive } => {
                let at = if inclusive { &mut max } else { &mut below };
                *at = at.min(limit);
            }
            _ => {}
        }
    }
    put("type", if whole { "integer" } else { "number" }.into());
    if above.is_finite() && above >= min {
        put("exclusiveMinimum", json::number(above));
    } else if min.is_finite() {
        put("minimum", json::number(min));
    }
    if below.is_finite() && below <= max {
        put("exclusiveMaximum", json::number(below));
    } else if max.is_finite() {
        put("maximum", json::number(max));
    }
}

/// Writes `anyOf: [{ type: "a" }, { type: "b" }]` as `type: ["a", "b"]`.
fn join_types(schema: &mut Map<String, Value>) {
    let Some(Value::Array(options)) = schema.get("anyOf") else {
        return;
    };
    if options.is_empty() || schema.contains_key("type") {
        return;
    }
    let mut types: Vec<Value> = Vec::new();
    for option in options {
        let of = option
            .get("type")
            .filter(|_| option.as_object().is_some_and(|of| of.len() == 1));
        let of = match of {
            Some(Value::Array(several)) => several.as_slice(),
            Some(one) => std::slice::from_ref(one),
            None => return,
        };
        for one in of {
            if !types.contains(one) {
                types.push(one.clone());
            }
        }
    }
    schema.shift_remove("anyOf");
    let joined = if types.len() == 1 {
        types.remove(0)
    } else {
        types.into()
    };
    schema.insert("type".to_owned(), joined);
}

const OBJECT_KEYS: [&str; 4] = ["type", "properties", "required", "additionalProperties"];

/// Writes an intersection of objects as the one object that they are together. As members of `allOf`, each
/// that refuses other keys would refuse those of the rest.
fn join_objects(schema: &mut Map<String, Value>) {
    let Some(Value::Array(members)) = schema.get("allOf") else {
        return;
    };
    if members.len() < 2 || OBJECT_KEYS.iter().any(|key| schema.contains_key(*key)) {
        return;
    }
    let choice = |member: &Value| {
        ["oneOf", "anyOf"]
            .into_iter()
            .find(|key| member.get(key).is_some_and(Value::is_array))
    };
    let joined = match members.iter().position(|member| choice(member).is_some()) {
        None => join(&members.iter().collect::<Vec<_>>()),
        Some(at) => {
            let key = choice(&members[at]).unwrap_or_default();
            if members[at].as_object().is_none_or(|member| member.len() != 1) {
                return;
            }
            let others = || {
                members
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| *index != at)
                    .map(|(_, member)| member)
            };
            let branches = members[at][key].as_array().into_iter().flatten();
            let branches: Option<Vec<_>> = branches
                .map(|branch| join(&others().chain([branch]).collect::<Vec<_>>()).map(Value::Object))
                .collect();
            branches.map(|branches| Map::from_iter([(key.to_owned(), branches.into())]))
        }
    };
    if let Some(joined) = joined {
        schema.shift_remove("allOf");
        schema.extend(joined);
    }
}

/// What an object says about a key that it does not name.
fn about_others(object: &Value) -> Option<&Value> {
    let others = object.get("additionalProperties")?;
    others.as_object().filter(|others| !others.is_empty()).map(|_| others)
}

fn join(objects: &[&Value]) -> Option<Map<String, Value>> {
    for object in objects {
        let object = object.as_object()?;
        if object.get("type")? != "object" || object.keys().any(|key| !OBJECT_KEYS.contains(&key.as_str())) {
            return None;
        }
    }
    let mut properties = Map::new();
    let mut required: Vec<Value> = Vec::new();
    for object in objects {
        for key in object["properties"].as_object().into_iter().flat_map(Map::keys) {
            if properties.contains_key(key) {
                continue;
            }
            let mut parts: Vec<&Value> = Vec::new();
            for other in objects {
                let part = other.get("properties").and_then(|of| of.get(key));
                if let Some(part) = part.or_else(|| about_others(other))
                    && !parts.contains(&part)
                {
                    parts.push(part);
                }
            }
            let joined = match parts.as_slice() {
                [part] => (*part).clone(),
                parts => join(parts).map_or_else(|| all_of(parts), Value::Object),
            };
            properties.insert(key.clone(), joined);
        }
        for key in object.get("required").and_then(Value::as_array).into_iter().flatten() {
            if !required.contains(key) {
                required.push(key.clone());
            }
        }
    }
    let mut out = Map::new();
    out.insert("type".to_owned(), "object".into());
    out.insert("properties".to_owned(), properties.into());
    if !required.is_empty() {
        out.insert("required".to_owned(), required.into());
    }
    let closed = |object: &&Value| object.get("additionalProperties") == Some(&Value::Bool(false));
    if objects.iter().all(closed) {
        out.insert("additionalProperties".to_owned(), false.into());
        return Some(out);
    }
    let mut others: Vec<&Value> = Vec::new();
    for about in objects.iter().filter_map(|object| about_others(object)) {
        if !others.contains(&about) {
            others.push(about);
        }
    }
    match others.as_slice() {
        [] => {}
        [one] => {
            out.insert("additionalProperties".to_owned(), (*one).clone());
        }
        several => {
            out.insert("additionalProperties".to_owned(), all_of(several));
        }
    }
    Some(out)
}

fn all_of(parts: &[&Value]) -> Value {
    let parts: Vec<Value> = parts.iter().map(|part| (*part).clone()).collect();
    Map::from_iter([("allOf".to_owned(), Value::Array(parts))]).into()
}
