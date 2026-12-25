//! A crate's schemas as data, read from what `schema-export/describe.mjs` wrote.
//!
//! A graph is text with a node on each line. A node is read when something first uses it, so a program
//! pays only for the schemas it meets.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::{Arc, LazyLock, OnceLock};

use orrery_js::json::{self, Map, Value};
use orrery_js::regexp::RegExp;

use crate::function::{Call, Function, Given, GivenValue};
use crate::issue::{Segment, ZodError};

/// The schemas of one crate.
pub struct Graph {
    name: &'static str,
    text: &'static str,
    /// The graphs this one points into.
    lower: &'static [&'static Graph],
    /// The functions its schemas call. A name that is not here is looked for in the lower graphs.
    functions: &'static [&'static [Function]],
    read: OnceLock<Read>,
}

struct Read {
    index: Index,
    lines: Vec<&'static str>,
    nodes: Vec<OnceLock<Node>>,
    functions: HashMap<&'static str, &'static Function>,
}

#[derive(Default)]
struct Index {
    /// A line, or `[graph, line]` for another name of a schema in a lower graph.
    names: HashMap<String, Value>,
    functions: Vec<(String, String)>,
}

impl Graph {
    pub const fn new(
        name: &'static str,
        text: &'static str,
        lower: &'static [&'static Graph],
        functions: &'static [&'static [Function]],
    ) -> Self {
        Self {
            name,
            text,
            lower,
            functions,
            read: OnceLock::new(),
        }
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    fn read(&self) -> &Read {
        self.read.get_or_init(|| {
            let lines: Vec<_> = self.text.lines().collect();
            let mut nodes = Vec::new();
            nodes.resize_with(lines.len(), OnceLock::new);
            let mut functions = HashMap::new();
            for function in self.functions.iter().copied().flatten() {
                functions.insert(function.name, function);
            }
            let index = lines
                .first()
                .map(|line| Index::from(json_line(line)))
                .unwrap_or_default();
            Read {
                index,
                lines,
                nodes,
                functions,
            }
        })
    }

    fn node(&'static self, id: u32) -> &'static Node {
        let read = self.read();
        let id = id as usize;
        read.nodes[id].get_or_init(|| Node::read(self, json_line(read.lines[id])))
    }

    /// The schema at a place as the exporter writes it.
    fn schema(&'static self, place: &Value) -> Schema {
        let line = |id: &Value| id.as_u64().unwrap_or_default() as u32;
        match place {
            Value::Array(far) => Schema::at(self.lower[line(&far[0]) as usize], line(&far[1])),
            near => Schema::at(self, line(near)),
        }
    }

    /// The schema a file exports under this name, such as `RunSchema`.
    pub fn find(&'static self, name: &str) -> Option<Schema> {
        Some(self.schema(self.read().index.names.get(name)?))
    }

    pub(crate) fn function(&self, name: &str) -> Option<&'static Function> {
        let own = self.read().functions.get(name).copied();
        own.or_else(|| self.lower.iter().find_map(|graph| graph.function(name)))
    }

    /// The functions of this graph's schemas that have no Rust yet, or whose TypeScript has changed
    /// since the Rust was written. A schema that calls a missing one accepts nothing.
    pub fn unwritten(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (name, hash) in &self.read().index.functions {
            match self.function(name) {
                None => out.push(format!("{name} ({hash}) has no Rust")),
                Some(found) if found.hash != hash => out.push(format!(
                    "{name} ({hash}) has changed since its Rust was written ({})",
                    found.hash
                )),
                Some(_) => {}
            }
        }
        out
    }

    /// The names that this graph's own lists have more than once: two people wrote the same function.
    fn repeated(&self) -> Vec<&'static str> {
        let mut seen = std::collections::HashSet::new();
        let names = self.functions.iter().copied().flatten().map(|function| function.name);
        names.filter(|name| !seen.insert(*name)).collect()
    }

    /// Reads every schema, and panics with the names of the functions that are not written, or written
    /// twice. For a test.
    pub fn check(&'static self) {
        for schema in self.all() {
            schema.node();
        }
        let unwritten = self.unwritten();
        assert!(
            unwritten.is_empty(),
            "{}: {} functions that the schemas call:\n  {}",
            self.name,
            unwritten.len(),
            unwritten.join("\n  ")
        );
        let repeated = self.repeated();
        assert!(
            repeated.is_empty(),
            "{}: written twice: {}",
            self.name,
            repeated.join(", ")
        );
    }

    /// Every node.
    pub fn all(&'static self) -> impl Iterator<Item = Schema> {
        (1..self.read().lines.len() as u32).map(move |id| Schema::at(self, id))
    }
}

impl fmt::Debug for Graph {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Graph({})", self.name)
    }
}

/// A line of a graph. The exporter wrote it, so it is an object.
fn json_line(line: &str) -> Map<String, Value> {
    match json::parse(line) {
        Ok(Value::Object(map)) => map,
        _ => unreachable!("a line of a schema graph is an object"),
    }
}

impl From<Map<String, Value>> for Index {
    fn from(mut line: Map<String, Value>) -> Self {
        let mut index = Self::default();
        if let Some(Value::Object(names)) = line.remove("names") {
            index.names.extend(names);
        }
        if let Some(Value::Object(functions)) = line.remove("functions") {
            for (name, hash) in functions {
                index.functions.push((name, text(hash)));
            }
        }
        index
    }
}

/// A Zod schema.
///
/// The generated ones are statics such as `RUN_SCHEMA`. [`extend`](Self::extend) and
/// [`omit`](Self::omit) make others.
#[derive(Clone)]
pub struct Schema(At);

#[derive(Clone)]
enum At {
    Graph(&'static Graph, u32),
    Built(Arc<Node>),
    /// One that is still being made, for a schema that holds itself.
    Later(Later),
}

/// Where a schema is put once it is made.
pub(crate) type Later = Arc<OnceLock<Schema>>;

static NOTHING: LazyLock<Node> = LazyLock::new(|| Node::new(Kind::Never));

impl Schema {
    pub const fn at(graph: &'static Graph, id: u32) -> Self {
        Self(At::Graph(graph, id))
    }

    pub fn build(node: Node) -> Self {
        Self(At::Built(Arc::new(node)))
    }

    pub(crate) fn later(place: Later) -> Self {
        Self(At::Later(place))
    }

    /// The place of a schema that is made later.
    pub(crate) fn place(&self) -> Option<&Later> {
        match &self.0 {
            At::Later(place) => Some(place),
            _ => None,
        }
    }

    /// What the schema says, for code that describes it.
    pub fn node(&self) -> &Node {
        match &self.0 {
            At::Graph(graph, id) => graph.node(*id),
            At::Built(node) => node,
            At::Later(place) => place.get().map_or(&NOTHING, Self::node),
        }
    }

    /// Whether this is the same schema and not only one that says the same.
    pub fn is(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (At::Graph(a, i), At::Graph(b, j)) => std::ptr::eq(*a, *b) && i == j,
            (At::Built(a), At::Built(b)) => Arc::ptr_eq(a, b),
            (At::Later(a), At::Later(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }

    /// The same for the same schema.
    pub(crate) fn key(&self) -> (usize, u32) {
        match &self.0 {
            At::Graph(graph, id) => (std::ptr::from_ref(*graph) as usize, *id),
            At::Built(node) => (Arc::as_ptr(node) as usize, u32::MAX),
            At::Later(place) => match place.get() {
                Some(made) => made.key(),
                None => (Arc::as_ptr(place) as usize, u32::MAX),
            },
        }
    }

    /// `schema.safeParse(value)`: the value with the schema's defaults and without the keys it does not have.
    pub fn safe_parse(&self, value: &Value) -> Result<Value, ZodError> {
        crate::run::parse(self, Some(value))
    }

    /// The same for a value that can be `undefined`.
    pub fn safe_parse_optional(&self, value: Option<&Value>) -> Result<Value, ZodError> {
        crate::run::parse(self, value)
    }

    /// `schema.parse(value)`: the error is a thrown `ZodError`.
    pub fn parse(&self, value: &Value) -> Result<Value, orrery_base::OrreryError> {
        Ok(self.safe_parse(value)?)
    }

    /// `schema.safeParse(value).success`
    pub fn accepts(&self, value: &Value) -> bool {
        self.safe_parse(value).is_ok()
    }

    /// Checks a value and reads it as the type made from this schema.
    pub fn read<T: serde::de::DeserializeOwned>(&self, value: &Value) -> Result<T, ZodError> {
        let value = self.safe_parse(value)?;
        json::from_value(value).map_err(|error| {
            let message = format!(
                "{} does not hold what its schema accepts: {error}",
                std::any::type_name::<T>()
            );
            ZodError::custom([] as [Segment; 0], message)
        })
    }

    /// The object this schema is, inside what wraps it.
    fn object(&self) -> Option<&Object> {
        match &self.node().kind {
            Kind::Object(object) => Some(object),
            Kind::Optional(of)
            | Kind::NonOptional(of)
            | Kind::Nullable(of)
            | Kind::Default { of, .. }
            | Kind::Lazy(of) => of.object(),
            _ => None,
        }
    }

    /// `schema.shape[name]`
    pub fn field(&self, name: &str) -> Option<&Schema> {
        self.object()?.field(name)
    }

    /// `name in schema.shape`
    pub fn has_field(&self, name: &str) -> bool {
        self.field(name).is_some()
    }

    /// `schema.omit({ … })`: the object without some fields, and without its own refinements.
    pub fn omit(&self, names: &[&str]) -> Self {
        self.with_shape(|shape| shape.retain(|(key, _)| !names.contains(&key.as_str())))
    }

    /// `schema.extend({ name: field })`
    pub fn extend(&self, name: &str, field: Schema) -> Self {
        self.with_shape(|shape| match shape.iter_mut().find(|(key, _)| key == name) {
            Some((_, old)) => *old = field,
            None => shape.push((name.to_owned(), field)),
        })
    }

    /// `schema.refine(function, message)`, for a schema made in Rust. `given` is what the function uses from
    /// around it.
    pub fn refine(&self, function: &'static Function, given: &[(&str, Value)], message: &str) -> Self {
        let mut node = self.node().clone();
        node.checks.push(Check {
            rule: Rule::Is {
                call: Call::to(function, given),
                path: Vec::new(),
            },
            error: Some(Message::Text(message.to_owned())),
            stops: false,
        });
        node.caps = caps(&node.checks);
        Self::build(node)
    }

    fn with_shape(&self, change: impl FnOnce(&mut Vec<(String, Schema)>)) -> Self {
        let Some(object) = self.object() else {
            return self.clone();
        };
        let mut shape = object.shape.clone();
        change(&mut shape);
        Self::build(Node::new(Kind::Object(Object::new(shape, object.rest.clone()))))
    }
}

impl fmt::Debug for Schema {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            At::Graph(graph, id) => write!(f, "Schema({}:{id})", graph.name),
            At::Built(node) => write!(f, "Schema({:?})", node.kind),
            At::Later(_) => f.write_str("Schema(the one around it)"),
        }
    }
}

/// Whether a property can be absent (`optin`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Absent {
    Refused,
    /// The property stays out of the result.
    Allowed,
    /// The schema has a value for it.
    Filled,
}

/// One schema.
#[derive(Debug, Clone)]
pub struct Node {
    pub kind: Kind,
    pub checks: Vec<Check>,
    /// The schema's own message, for its own issues and those of a check that has none.
    pub error: Option<Message>,
    /// `.describe(…)`
    pub description: Option<String>,
    pub absent: Absent,
    /// Whether the result can leave the property out (`optout`).
    pub optional: bool,
    /// The length limits before any other check: a list past one is refused before its items are read.
    pub(crate) caps: Vec<usize>,
}

#[derive(Debug, Clone)]
pub enum Kind {
    String,
    Number,
    Boolean,
    Null,
    Undefined,
    Unknown,
    Never,
    /// `z.custom`: its check has the function.
    Custom,
    Literal(Vec<Value>),
    Enum(Vec<Value>),
    Array(Schema),
    Object(Object),
    Record {
        key: Schema,
        value: Schema,
        keys: Keys,
    },
    Union(Vec<Schema>),
    /// `z.xor`: exactly one of them.
    OneOf(Vec<Schema>),
    /// A discriminated union. `options` has each tag and which schema it picks.
    Tagged {
        tag: String,
        of: Vec<Schema>,
        options: Vec<(Value, usize)>,
    },
    Both(Schema, Schema),
    Tuple {
        items: Vec<Schema>,
        /// The schema of the items after those.
        rest: Option<Schema>,
    },
    Optional(Schema),
    /// `z.nonoptional`, and each field that `schema.required()` names.
    NonOptional(Schema),
    Nullable(Schema),
    Default {
        of: Schema,
        value: Value,
    },
    Pipe(Schema, Schema),
    Transform(Call),
    Lazy(Schema),
}

/// The keys of a record.
#[derive(Debug, Clone)]
pub enum Keys {
    /// Any that the key's schema accepts.
    Any,
    /// Some of an enum's (`z.partialRecord`).
    Known,
    /// All of an enum's.
    All(Vec<Value>),
    /// `z.looseRecord`: a key that its schema refuses is let through with whatever it has.
    Loose,
}

#[derive(Debug, Clone)]
pub struct Object {
    pub shape: Vec<(String, Schema)>,
    pub rest: Rest,
    index: HashMap<String, usize>,
}

/// What becomes of a key that the shape does not have.
#[derive(Debug, Clone)]
pub enum Rest {
    Dropped,
    Refused,
    Read(Schema),
}

impl Object {
    pub fn new(shape: Vec<(String, Schema)>, rest: Rest) -> Self {
        let index = shape
            .iter()
            .enumerate()
            .map(|(at, (key, _))| (key.clone(), at))
            .collect();
        Self { shape, rest, index }
    }

    pub fn field(&self, name: &str) -> Option<&Schema> {
        Some(&self.shape[*self.index.get(name)?].1)
    }
}

/// A message that takes the place of Zod's.
#[derive(Debug, Clone)]
pub enum Message {
    Text(String),
    Made(Call),
}

#[derive(Debug, Clone)]
pub struct Check {
    pub rule: Rule,
    pub error: Option<Message>,
    /// `abort`: no check after this one runs once it has failed.
    pub stops: bool,
}

#[derive(Debug, Clone)]
pub enum Rule {
    /// Zod compares a length with whatever number it was given: a written schema may say `-1` or `2.5`.
    MinLength(f64),
    MaxLength(f64),
    Length(f64),
    AtLeast {
        limit: f64,
        inclusive: bool,
    },
    AtMost {
        limit: f64,
        inclusive: bool,
    },
    Integer,
    Pattern {
        format: String,
        regexp: RegExp,
    },
    Url {
        protocol: Option<RegExp>,
    },
    Trim,
    /// `refine`. The path is where its issue is.
    Is {
        call: Call,
        path: Vec<Segment>,
    },
    /// `superRefine`
    Issues(Call),
    MultipleOf(f64),
    /// A string format that takes more than a pattern.
    Format(Format),
    /// Only these keys, and those that a pattern matches.
    Keys {
        names: Vec<String>,
        patterns: Vec<RegExp>,
    },
    /// What JSON Schema asks of an object as it came in, before its schema reads it.
    Properties {
        min: Option<f64>,
        max: Option<f64>,
        names: Option<Schema>,
    },
    /// The same for a list.
    Items {
        unique: bool,
        contains: Option<Schema>,
        min: Option<f64>,
        max: Option<f64>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Base64,
    Base64Url,
    CreditCard,
    CidrV6,
    Hostname,
    Iban,
    IpV6,
    Jwt,
}

fn text(value: Value) -> String {
    match value {
        Value::String(text) => text,
        _ => String::new(),
    }
}

/// Reads the parts of a node.
struct Reader {
    graph: &'static Graph,
    line: Map<String, Value>,
}

impl Reader {
    fn take(&mut self, key: &str) -> Value {
        self.line.get_mut(key).map(Value::take).unwrap_or_default()
    }

    fn text(&mut self, key: &str) -> Option<String> {
        match self.take(key) {
            Value::String(text) => Some(text),
            _ => None,
        }
    }

    fn list(&mut self, key: &str) -> Vec<Value> {
        match self.take(key) {
            Value::Array(list) => list,
            _ => Vec::new(),
        }
    }

    fn has(&self, key: &str) -> bool {
        self.line.contains_key(key)
    }

    fn number(&mut self, key: &str) -> f64 {
        self.take(key).as_f64().unwrap_or_default()
    }

    fn schema(&self, id: &Value) -> Schema {
        self.graph.schema(id)
    }

    fn of(&mut self) -> Schema {
        let id = self.take("of");
        self.schema(&id)
    }

    fn all(&mut self) -> Vec<Schema> {
        let ids = self.list("of");
        ids.iter().map(|id| self.schema(id)).collect()
    }

    fn pair(&mut self) -> (Schema, Schema) {
        let ids = self.list("of");
        (self.schema(&ids[0]), self.schema(&ids[1]))
    }

    fn call(&mut self, key: &str) -> Call {
        let name = self.text(key).unwrap_or_default();
        let mut given = BTreeMap::new();
        if let Value::Object(values) = self.take("given") {
            for (name, mut value) in values {
                let value = match value.get("schema") {
                    Some(id) => GivenValue::Schema(self.schema(id)),
                    None => GivenValue::Value(value.get_mut("value").map(Value::take).unwrap_or_default()),
                };
                given.insert(name, value);
            }
        }
        Call::new(self.graph, name, Given(given))
    }

    fn regexp(&mut self) -> RegExp {
        let pattern = self.text("p").unwrap_or_default();
        let flags = self.text("fl").unwrap_or_default();
        // The test of each crate's graph reads every node, so a pattern that Rust refuses is found there.
        RegExp::new(&pattern, &flags).unwrap_or_else(|error| unreachable!("the pattern /{pattern}/{flags}: {error}"))
    }

    fn message(&mut self) -> Option<Message> {
        if self.has("ef") {
            return Some(Message::Made(self.call("ef")));
        }
        self.text("e").map(Message::Text)
    }

    fn check(mut self) -> Check {
        let name = self.text("c").unwrap_or_default();
        let rule = match name.as_str() {
            "min" => Rule::MinLength(self.number("n")),
            "max" => Rule::MaxLength(self.number("n")),
            "len" => Rule::Length(self.number("n")),
            "gt" | "gte" => Rule::AtLeast {
                limit: self.number("n"),
                inclusive: name == "gte",
            },
            "lt" | "lte" => Rule::AtMost {
                limit: self.number("n"),
                inclusive: name == "lte",
            },
            "int" => Rule::Integer,
            "re" => Rule::Pattern {
                format: self.text("format").unwrap_or_default(),
                regexp: self.regexp(),
            },
            "base64" => Rule::Format(Format::Base64),
            "url" => Rule::Url {
                protocol: self.has("p").then(|| self.regexp()),
            },
            "trim" => Rule::Trim,
            "is" => Rule::Is {
                call: self.call("f"),
                path: self.list("at").into_iter().map(segment).collect(),
            },
            "issues" => Rule::Issues(self.call("f")),
            other => unreachable!("a schema check {other:?}"),
        };
        Check {
            rule,
            error: self.message(),
            stops: self.has("stop"),
        }
    }
}

fn segment(value: Value) -> Segment {
    match value {
        Value::Number(index) => Segment::Index(index.as_u64().unwrap_or_default() as usize),
        other => Segment::Key(text(other)),
    }
}

impl Node {
    /// A node of its own, without checks: an object, in what code outside a graph makes.
    pub fn new(kind: Kind) -> Self {
        let filled = |of: &Schema| match of.node().absent {
            Absent::Filled => Absent::Filled,
            _ => Absent::Allowed,
        };
        let (absent, optional) = match &kind {
            Kind::Optional(of) => (filled(of), true),
            Kind::Nullable(of) | Kind::Lazy(of) => (of.node().absent, of.node().optional),
            Kind::Default { .. } => (Absent::Filled, false),
            Kind::Pipe(from, to) => (from.node().absent, to.node().optional),
            Kind::Transform(_) => (Absent::Allowed, false),
            Kind::Union(of) | Kind::OneOf(of) | Kind::Tagged { of, .. } => {
                let absent = of.iter().map(|of| of.node().absent).max().unwrap_or(Absent::Refused);
                (absent, of.iter().any(|of| of.node().optional))
            }
            _ => (Absent::Refused, false),
        };
        Self {
            kind,
            checks: Vec::new(),
            error: None,
            description: None,
            absent,
            optional,
            caps: Vec::new(),
        }
    }

    /// The node with checks, in the order that they run.
    pub fn with_checks(mut self, checks: impl IntoIterator<Item = Rule>) -> Self {
        self.checks.extend(checks.into_iter().map(|rule| Check {
            rule,
            error: None,
            stops: false,
        }));
        self.caps = caps(&self.checks);
        self
    }

    pub fn describe(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    fn read(graph: &'static Graph, line: Map<String, Value>) -> Self {
        let mut line = Reader { graph, line };
        let kind = match line.text("k").unwrap_or_default().as_str() {
            "string" => Kind::String,
            "number" => Kind::Number,
            "boolean" => Kind::Boolean,
            "null" => Kind::Null,
            "undefined" => Kind::Undefined,
            "unknown" => Kind::Unknown,
            "never" => Kind::Never,
            "custom" => Kind::Custom,
            "literal" => Kind::Literal(line.list("v")),
            "enum" => Kind::Enum(line.list("v")),
            "array" => Kind::Array(line.of()),
            "object" => {
                let shape = line.list("shape");
                let shape = shape.into_iter().map(|mut pair| {
                    let id = pair[1].take();
                    (text(pair[0].take()), line.schema(&id))
                });
                let shape = shape.collect();
                let rest = if line.has("strict") {
                    Rest::Refused
                } else if line.has("rest") {
                    let id = line.take("rest");
                    Rest::Read(line.schema(&id))
                } else {
                    Rest::Dropped
                };
                Kind::Object(Object::new(shape, rest))
            }
            "record" => {
                let key = line.take("key");
                Kind::Record {
                    key: line.schema(&key),
                    value: line.of(),
                    keys: if line.has("known") {
                        Keys::Known
                    } else if line.has("v") {
                        Keys::All(line.list("v"))
                    } else {
                        Keys::Any
                    },
                }
            }
            "union" => Kind::Union(line.all()),
            "tagged" => {
                let options = line.list("v").into_iter().map(|mut pair| {
                    let at = pair[1].as_u64().unwrap_or_default() as usize;
                    (pair[0].take(), at)
                });
                Kind::Tagged {
                    options: options.collect(),
                    tag: line.text("tag").unwrap_or_default(),
                    of: line.all(),
                }
            }
            "both" => {
                let (left, right) = line.pair();
                Kind::Both(left, right)
            }
            "tuple" => Kind::Tuple {
                items: line.all(),
                rest: None,
            },
            "optional" => Kind::Optional(line.of()),
            "nonoptional" => Kind::NonOptional(line.of()),
            "nullable" => Kind::Nullable(line.of()),
            "default" => Kind::Default {
                of: line.of(),
                value: line.take("v"),
            },
            "pipe" => {
                let (from, to) = line.pair();
                Kind::Pipe(from, to)
            }
            "transform" => Kind::Transform(line.call("f")),
            "lazy" => Kind::Lazy(line.of()),
            other => unreachable!("a schema of kind {other:?}"),
        };
        let checks = line.list("checks").into_iter().map(|check| match check {
            Value::Object(line) => Reader { graph, line }.check(),
            _ => unreachable!("a schema check is an object"),
        });
        let checks: Vec<_> = checks.collect();
        Self {
            caps: caps(&checks),
            kind,
            checks,
            error: line.message(),
            description: line.text("d"),
            absent: match line.text("oi").as_deref() {
                None => Absent::Refused,
                Some("defaulted") => Absent::Filled,
                Some(_) => Absent::Allowed,
            },
            optional: line.has("oo"),
        }
    }
}

fn caps(checks: &[Check]) -> Vec<usize> {
    let sizes = checks
        .iter()
        .take_while(|check| check.rule.max_length().is_some() || matches!(check.rule, Rule::MinLength(_)))
        .enumerate();
    sizes
        .filter(|(_, check)| check.rule.max_length().is_some())
        .map(|(at, _)| at)
        .collect()
}

impl Rule {
    pub(crate) fn max_length(&self) -> Option<f64> {
        match self {
            Self::MaxLength(limit) | Self::Length(limit) => Some(*limit),
            _ => None,
        }
    }
}
