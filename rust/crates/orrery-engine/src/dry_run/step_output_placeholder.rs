//! A stand-in for a typed step's answer in a dry run (#1809): one JSON value shaped by the step's
//! `output.schema`, so the steps after it have their inputs. From
//! packages/engine/src/step-output-placeholder.ts. The same schema always gives the same value, and it
//! is always checked with [`check_step_output`], the check a live answer gets, before it is returned.
//!
//! What it picks, where the schema leaves a choice: its `default`, `const` or first `enum` value;
//! `true`; the number nearest zero that fits; the text `dry-run`, or a fixed value of a known `format`;
//! one item per list; the first alternative that is not null. Optional properties are filled in too,
//! since a later template may read them, and left out when that does not fit. Some schemas have no
//! stand-in it can work out (a `pattern`, say): then there is none.

use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;
use orrery_base::{Json, JsonObject, Result, json};
use orrery_js::json::{number, stringify, stringify_indent};
use orrery_js::string;
use orrery_model::artifact::{StepAnswer, check_step_output};

/// The most characters a stand-in may take as it is recorded ([`serialize_output`]: escapes and
/// indentation counted). A schema can ask for any size, and its own `default`, `const` and `enum`
/// values count like the rest.
pub const MAX_PLACEHOLDER_CHARS: usize = 64 * 1024;
/// The most objects and lists it may nest.
pub const MAX_PLACEHOLDER_DEPTH: usize = 64;

const TEXT: &str = "dry-run";

/// A typed step's result as the text of its artifact.
pub fn serialize_output(value: &Json) -> String {
    stringify_indent(value, 2)
}

/// Whether `value` nests at most `levels` objects and lists. It stops looking past that.
fn nests_within(value: &Json, levels: usize) -> bool {
    let fits = |inner: &Json| nests_within(inner, levels - 1);
    match value {
        Json::Array(items) => levels > 0 && items.iter().all(fits),
        Json::Object(fields) => levels > 0 && fields.values().all(fits),
        _ => true,
    }
}

fn known_format(format: &str) -> Option<&'static str> {
    Some(match format {
        "date-time" => "2000-01-01T00:00:00Z",
        "date" => "2000-01-01",
        "time" => "00:00:00Z",
        "duration" => "PT0S",
        "email" => "dry-run@example.com",
        "hostname" => "example.com",
        "ipv4" => "192.0.2.1",
        "ipv6" => "2001:db8::1",
        "uri" | "uri-reference" => "https://example.com/dry-run",
        "uuid" | "guid" => "00000000-0000-4000-8000-000000000000",
        _ => return None,
    })
}

/// The value would pass one of the limits.
struct TooLarge;

/// A value, or none when none can be worked out.
type Built<T = Json> = Result<Option<T>, TooLarge>;

/// The keywords of one schema, or of several laid over each other. They are only pointed at, however
/// often a list asks for the same item: a schema can be large.
#[derive(Clone, Default)]
struct Keywords<'a> {
    /// All but the two that schemas laid over each other share.
    own: HashMap<&'a str, &'a Json>,
    properties: Option<IndexMap<&'a str, &'a Json>>,
    required: Option<Vec<&'a str>>,
}

impl<'a> Keywords<'a> {
    fn of(schema: &'a JsonObject) -> Self {
        let mut keywords = Keywords::default();
        keywords.lay_over(schema);
        keywords
    }

    /// `schema`'s keywords over these, their properties and required names joined.
    fn lay_over(&mut self, schema: &'a JsonObject) {
        for (key, value) in schema {
            match key.as_str() {
                "properties" => {
                    self.properties = value.as_object().map(|more| {
                        let mut joined = self.properties.take().unwrap_or_default();
                        joined.extend(more.iter().map(|(name, schema)| (name.as_str(), schema)));
                        joined
                    });
                }
                "required" => {
                    self.required = value.as_array().map(|more| {
                        let mut joined = self.required.take().unwrap_or_default();
                        joined.extend(more.iter().filter_map(Json::as_str));
                        joined
                    });
                }
                key => {
                    self.own.insert(key, value);
                }
            }
        }
    }

    fn get(&self, key: &str) -> Option<&'a Json> {
        self.own.get(key).copied()
    }

    fn text(&self, key: &str) -> Option<&'a str> {
        self.get(key)?.as_str()
    }

    fn number(&self, key: &str) -> Option<f64> {
        self.get(key)?.as_f64()
    }

    fn list(&self, key: &str) -> Option<&'a [Json]> {
        self.get(key)?.as_array().map(Vec::as_slice)
    }

    /// Takes the list at `key` out, if there is one.
    fn take_list(&mut self, key: &str) -> Option<&'a [Json]> {
        let list = self.list(key)?;
        self.own.remove(key);
        Some(list)
    }
}

/// What a place in a schema asks for.
enum Asked<'a> {
    /// `true`
    Anything,
    Keywords(Keywords<'a>),
    /// Nothing that a value can be worked out for.
    Unknown,
}

impl<'a> From<&'a Json> for Asked<'a> {
    fn from(schema: &'a Json) -> Self {
        match schema {
            Json::Bool(true) => Asked::Anything,
            Json::Object(schema) => Asked::Keywords(Keywords::of(schema)),
            _ => Asked::Unknown,
        }
    }
}

/// The candidate nearest zero that keeps to the schema's bounds and step.
fn number_within(schema: &Keywords<'_>) -> Option<f64> {
    let min = schema.number("minimum").unwrap_or(f64::NEG_INFINITY);
    let above = schema.number("exclusiveMinimum").unwrap_or(f64::NEG_INFINITY);
    let max = schema.number("maximum").unwrap_or(f64::INFINITY);
    let below = schema.number("exclusiveMaximum").unwrap_or(f64::INFINITY);
    let step = schema.number("multipleOf").unwrap_or(1.0);
    let (low, high) = (min.max(above), max.min(below));
    let up = (low / step).ceil() * step;
    let down = (high / step).floor() * step;
    let mut candidates = vec![0.0, up, up + step, down, down - step];
    if schema.get("multipleOf").is_none() {
        candidates.extend([low, high, (low + high) / 2.0]);
    }
    let whole = schema.text("type") == Some("integer");
    let fits =
        |n: &f64| n.is_finite() && *n >= min && *n > above && *n <= max && *n < below && (!whole || n.fract() == 0.0);
    let fitting = candidates.into_iter().filter(fits);
    // The first of those equally near.
    fitting.min_by(|a, b| a.abs().total_cmp(&b.abs()))
}

/// Works out one value. Its own limits only stop the work early, on an estimate: [`placeholder_output`]
/// checks the result.
struct Builder<'a> {
    root: &'a Json,
    /// Fill in what the schema leaves optional, not only what it requires.
    optional: bool,
    chars: f64,
    depth: usize,
    /// The references being followed: one met again would never end.
    following: HashSet<&'a str>,
}

impl<'a> Builder<'a> {
    fn new(root: &'a Json, optional: bool) -> Self {
        Builder {
            root,
            optional,
            chars: 0.0,
            depth: 0,
            following: HashSet::new(),
        }
    }

    /// A value for `schema`, or none when none can be worked out.
    fn build(&mut self, schema: Asked<'a>) -> Built {
        self.spend(4.0)?;
        self.depth += 1;
        if self.depth > MAX_PLACEHOLDER_DEPTH {
            return Err(TooLarge);
        }
        let value = match schema {
            Asked::Anything => self.text(TEXT.to_owned()).map(Some),
            Asked::Unknown => Ok(None),
            Asked::Keywords(schema) => self.value(schema),
        };
        self.depth -= 1;
        value
    }

    fn value(&mut self, mut schema: Keywords<'a>) -> Built {
        if let Some(default) = schema.get("default") {
            return self.literal(default);
        }
        if let Some(reference) = schema.text("$ref") {
            return self.follow(reference);
        }
        if let Some(only) = schema.get("const") {
            return self.literal(only);
        }
        if let Some(values) = schema.list("enum") {
            let first = values.iter().find(|value| !value.is_null()).or(values.first());
            return first.map_or(Ok(None), |value| self.literal(value));
        }
        if let Some(parts) = schema.take_list("allOf") {
            for part in parts {
                if let Some(Json::Object(part)) = self.dereferenced(part) {
                    schema.lay_over(part);
                }
            }
            return self.build(Asked::Keywords(schema));
        }
        for key in ["anyOf", "oneOf"] {
            if let Some(branches) = schema.take_list(key) {
                return self.first(branches, |branch| {
                    let mut schema = schema.clone();
                    if let Json::Object(branch) = branch {
                        schema.lay_over(branch);
                    }
                    schema
                });
            }
        }
        if let Some(types) = schema.list("type") {
            return self.first(types, |of| {
                let mut schema = schema.clone();
                schema.own.insert("type", of);
                schema
            });
        }
        let of = match schema.get("type") {
            Some(Json::String(of)) => of.as_str(),
            None | Some(Json::Null) if schema.properties.is_some() => "object",
            None | Some(Json::Null) => return self.text(TEXT.to_owned()).map(Some),
            Some(_) => return Ok(None),
        };
        match of {
            "object" => self.object(&schema),
            "array" => self.array(&schema),
            "string" => self.string(&schema).map(Some),
            "integer" | "number" => Ok(number_within(&schema).map(number)),
            "boolean" => Ok(Some(json!(true))),
            "null" => Ok(Some(Json::Null)),
            _ => Ok(None),
        }
    }

    fn object(&mut self, schema: &Keywords<'a>) -> Built {
        let required: HashSet<&str> = schema.required.iter().flatten().copied().collect();
        let mut names: IndexMap<&str, Option<&Json>> = IndexMap::new();
        names.extend(schema.properties.iter().flatten().map(|(name, of)| (*name, Some(*of))));
        for name in schema.required.iter().flatten() {
            names.entry(name).or_default();
        }
        let mut fields = JsonObject::new();
        for (name, of) in names {
            let needed = required.contains(name);
            if !self.optional && !needed {
                continue;
            }
            self.spend(string::len(name) as f64)?;
            match self.build(of.map_or(Asked::Anything, Asked::from))? {
                Some(value) => {
                    fields.insert(name.to_owned(), value);
                }
                None if needed => return Ok(None),
                None => {}
            }
        }
        Ok(Some(Json::Object(fields)))
    }

    fn array(&mut self, schema: &Keywords<'a>) -> Built {
        let least = schema.number("minItems").unwrap_or(0.0);
        let most = schema.number("maxItems").unwrap_or(f64::INFINITY);
        let fixed = schema.list("prefixItems").unwrap_or_default();
        let filled = if self.optional { fixed.len().max(1) } else { 0 };
        let wanted = least.max(most.min(filled as f64));
        let rest = schema.get("items").filter(|items| !items.is_null());
        let mut items = Vec::new();
        while (items.len() as f64) < wanted {
            let next = fixed.get(items.len()).or(rest).map_or(Asked::Anything, Asked::from);
            match self.build(next)? {
                Some(value) => items.push(value),
                None if items.len() as f64 >= least => break,
                None => return Ok(None),
            }
        }
        Ok(Some(Json::Array(items)))
    }

    fn string(&mut self, schema: &Keywords<'a>) -> Result<Json, TooLarge> {
        if let Some(known) = schema.text("format").and_then(known_format) {
            return self.text(known.to_owned());
        }
        let least = schema.number("minLength").unwrap_or(0.0);
        self.spend(least)?;
        let text = string::pad_end(TEXT, least as usize, " dry-run");
        let most = schema.number("maxLength").map(|most| most as isize);
        self.text(string::slice(&text, 0, most))
    }

    /// The first alternative with a value, null only when nothing else has one.
    fn first(&mut self, alternatives: &'a [Json], schema: impl Fn(&'a Json) -> Keywords<'a>) -> Built {
        let mut fallback = None;
        for alternative in alternatives {
            match self.build(Asked::Keywords(schema(alternative)))? {
                Some(Json::Null) => fallback = Some(Json::Null),
                Some(value) => return Ok(Some(value)),
                None => {}
            }
        }
        Ok(fallback)
    }

    fn follow(&mut self, reference: &'a str) -> Built {
        if !self.following.insert(reference) {
            return Ok(None);
        }
        let target = self.target(reference).map_or(Asked::Unknown, Asked::from);
        let value = self.build(target);
        self.following.remove(reference);
        value
    }

    /// The local schema a reference names (`#`, `#/$defs/<name>`), as the check resolves it.
    fn target(&self, reference: &str) -> Option<&'a Json> {
        if reference == "#" {
            return Some(self.root);
        }
        let path = reference.strip_prefix("#/")?;
        let name = path.strip_prefix("$defs/").or(path.strip_prefix("definitions/"))?;
        if name.is_empty() || name.contains('/') {
            return None;
        }
        let given = |key: &str| self.root.get(key).filter(|defs| !defs.is_null());
        let defs = given("$defs").or_else(|| given("definitions"))?;
        defs.as_object()?.get(&name.replace("~1", "/").replace("~0", "~"))
    }

    /// A part of an `allOf`, as what it names when it is a reference, so the parts can be merged.
    fn dereferenced(&self, part: &'a Json) -> Option<&'a Json> {
        match part.as_object()?.get("$ref") {
            Some(Json::String(reference)) => self.target(reference),
            _ => Some(part),
        }
    }

    fn literal(&mut self, value: &Json) -> Built {
        if !nests_within(value, MAX_PLACEHOLDER_DEPTH) {
            return Err(TooLarge);
        }
        self.spend(string::len(&stringify(value)) as f64)?;
        Ok(Some(value.clone()))
    }

    fn text(&mut self, value: String) -> Result<Json, TooLarge> {
        self.spend(string::len(&value) as f64)?;
        Ok(Json::String(value))
    }

    /// Never gives any back, whatever length a schema names.
    fn spend(&mut self, chars: f64) -> Result<(), TooLarge> {
        self.chars += chars.max(0.0);
        if self.chars > MAX_PLACEHOLDER_CHARS as f64 {
            return Err(TooLarge);
        }
        Ok(())
    }
}

/// A value that matches `schema` as a typed step's answer must and is within the limits above, or none
/// when none was found.
pub fn placeholder_output(schema: &IndexMap<String, Json>) -> Result<Option<Json>> {
    let fields = schema.iter().map(|(key, value)| (key.clone(), value.clone()));
    let root = Json::Object(fields.collect());
    for optional in [true, false] {
        let Ok(built) = Builder::new(&root, optional).build(Asked::from(&root)) else {
            continue;
        };
        let answer = built.as_ref().map(stringify);
        // Measured on what the check returns, which is what is recorded: it can add defaults of its own.
        if let StepAnswer::Value(value) = check_step_output(schema, answer.as_deref())?
            && nests_within(&value, MAX_PLACEHOLDER_DEPTH)
            && string::len(&serialize_output(&value)) <= MAX_PLACEHOLDER_CHARS
        {
            return Ok(Some(value));
        }
    }
    Ok(None)
}
