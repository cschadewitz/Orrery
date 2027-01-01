//! The values the expression language works on: JavaScript's, with its coercions.
//!
//! JSON has no `undefined`, `NaN` or `Infinity`, and an expression can produce each of them, so
//! this is wider than a JSON value. Arrays and objects are shared, and `===` on them compares
//! identity, as in JavaScript.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::fmt;
use std::rc::Rc;

use indexmap::IndexMap;
use serde_json::{Map, Value};

use orrery_base::OrreryError;
use orrery_js::json::Exotic;

pub type JsObject = IndexMap<Rc<str>, JsValue>;

#[derive(Clone, Default)]
pub enum JsValue {
    #[default]
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(Rc<str>),
    Array(Rc<Vec<JsValue>>),
    Object(Rc<JsObject>),
    /// A method every JavaScript array, string or object has, reached by name (`items.map`). It
    /// cannot be called, but it is there: `exists(items.map)` is true.
    Method(&'static str),
    /// An object that is told of what is read of it.
    Host(Rc<dyn HostObject>),
}

/// An object with accessors, or behind a `Proxy`. None of these can fail: where JavaScript would throw,
/// the object keeps that to itself and gives `undefined`, and whoever made it asks it afterwards.
pub trait HostObject {
    /// `Object.keys(object)`, which reads no value.
    fn keys(&self) -> Vec<Rc<str>>;
    /// `object[key]`.
    fn get(&self, key: &str) -> JsValue;
    /// `key in object`.
    fn has(&self, key: &str) -> bool;
    /// `String(object)`.
    fn text(&self) -> Rc<str>;
}

/// What `typeof` says, as error messages name it.
impl JsValue {
    pub fn type_of(&self) -> &'static str {
        match self {
            JsValue::Undefined => "undefined",
            JsValue::Null | JsValue::Array(_) | JsValue::Object(_) | JsValue::Host(_) => "object",
            JsValue::Bool(_) => "boolean",
            JsValue::Number(_) => "number",
            JsValue::String(_) => "string",
            JsValue::Method(_) => "function",
        }
    }

    pub fn string(s: impl Into<Rc<str>>) -> Self {
        JsValue::String(s.into())
    }

    pub fn array(items: impl IntoIterator<Item = JsValue>) -> Self {
        JsValue::Array(Rc::new(items.into_iter().collect()))
    }

    pub fn object<K: Into<Rc<str>>>(entries: impl IntoIterator<Item = (K, JsValue)>) -> Self {
        JsValue::Object(Rc::new(entries.into_iter().map(|(k, v)| (k.into(), v)).collect()))
    }

    /// `undefined` or `null`.
    pub fn is_nullish(&self) -> bool {
        matches!(self, JsValue::Undefined | JsValue::Null)
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            JsValue::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[JsValue]> {
        match self {
            JsValue::Array(items) => Some(items),
            _ => None,
        }
    }

    /// Orrery's truthiness: an empty array or object is false, the rest is JavaScript's.
    pub fn truthy(&self) -> bool {
        match self {
            JsValue::Undefined | JsValue::Null => false,
            JsValue::Bool(b) => *b,
            JsValue::Number(n) => *n != 0.0 && !n.is_nan(),
            JsValue::String(s) => !s.is_empty(),
            JsValue::Array(items) => !items.is_empty(),
            JsValue::Object(entries) => !entries.is_empty(),
            JsValue::Host(object) => !object.keys().is_empty(),
            JsValue::Method(_) => true,
        }
    }

    /// `Boolean(value)`, as TypeScript code that tests a result with `if` sees it: every array and
    /// object is true, empty ones too.
    pub fn boolean(&self) -> bool {
        matches!(self, JsValue::Array(_) | JsValue::Object(_) | JsValue::Host(_)) || self.truthy()
    }

    /// `===`.
    pub fn strict_eq(&self, other: &JsValue) -> bool {
        match (self, other) {
            (JsValue::Undefined, JsValue::Undefined) | (JsValue::Null, JsValue::Null) => true,
            (JsValue::Bool(a), JsValue::Bool(b)) => a == b,
            (JsValue::Number(a), JsValue::Number(b)) => a == b,
            (JsValue::String(a), JsValue::String(b)) => a == b,
            (JsValue::Array(a), JsValue::Array(b)) => Rc::ptr_eq(a, b),
            (JsValue::Object(a), JsValue::Object(b)) => Rc::ptr_eq(a, b),
            (JsValue::Host(a), JsValue::Host(b)) => std::ptr::addr_eq(Rc::as_ptr(a), Rc::as_ptr(b)),
            (JsValue::Method(a), JsValue::Method(b)) => a == b,
            _ => false,
        }
    }

    /// `String(value)`.
    pub fn to_js_string(&self) -> Rc<str> {
        match self {
            JsValue::Undefined => "undefined".into(),
            JsValue::Null => "null".into(),
            JsValue::Bool(b) => if *b { "true" } else { "false" }.into(),
            JsValue::Number(n) => orrery_js::number::to_string(*n).into(),
            JsValue::String(s) => s.clone(),
            JsValue::Array(items) => {
                let parts: Vec<Rc<str>> = items
                    .iter()
                    .map(|v| if v.is_nullish() { "".into() } else { v.to_js_string() })
                    .collect();
                parts.join(",").into()
            }
            JsValue::Object(_) => "[object Object]".into(),
            JsValue::Host(object) => object.text(),
            JsValue::Method(name) => format!("function {name}() {{ [native code] }}").into(),
        }
    }

    /// `Number(value)`.
    pub fn to_number(&self) -> f64 {
        match self {
            JsValue::Undefined | JsValue::Object(_) | JsValue::Method(_) => f64::NAN,
            JsValue::Null => 0.0,
            JsValue::Bool(b) => f64::from(u8::from(*b)),
            JsValue::Number(n) => *n,
            JsValue::String(s) => orrery_js::number::from_string(s),
            JsValue::Array(_) | JsValue::Host(_) => orrery_js::number::from_string(&self.to_js_string()),
        }
    }

    /// How `<` and its relatives order two values; `None` when either is not a number.
    pub fn compare(&self, other: &JsValue) -> Option<Ordering> {
        fn primitive(v: &JsValue) -> JsValue {
            match v {
                JsValue::Array(_) | JsValue::Object(_) | JsValue::Host(_) | JsValue::Method(_) => {
                    JsValue::String(v.to_js_string())
                }
                _ => v.clone(),
            }
        }
        match (primitive(self), primitive(other)) {
            (JsValue::String(a), JsValue::String(b)) => Some(orrery_js::string::compare(&a, &b)),
            (a, b) => a.to_number().partial_cmp(&b.to_number()),
        }
    }

    /// An own enumerable string key's value, as `Object.values`/`record[key]` see it.
    pub fn entries(&self) -> Vec<(Rc<str>, JsValue)> {
        match self {
            JsValue::Array(items) => items
                .iter()
                .enumerate()
                .map(|(i, v)| (Rc::from(i.to_string()), v.clone()))
                .collect(),
            JsValue::Object(entries) => entries.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            JsValue::Host(object) => {
                let keys = object.keys().into_iter();
                keys.map(|key| (key.clone(), object.get(&key))).collect()
            }
            _ => Vec::new(),
        }
    }

    /// `value[key]`: an own property, then what the prototype has.
    pub fn property(&self, key: &str) -> JsValue {
        match self {
            JsValue::Object(entries) => entries.get(key).cloned().unwrap_or_else(|| inherited(key)),
            JsValue::Host(object) => object.get(key),
            JsValue::Array(items) => match array_index(key) {
                Some(i) => items.get(i).cloned().unwrap_or_default(),
                None if key == "length" => JsValue::Number(items.len() as f64),
                None => method(key, &[ARRAY_METHODS, OBJECT_METHODS]),
            },
            JsValue::String(s) => match array_index(key) {
                Some(i) => match orrery_js::string::char_code_at(s, i) {
                    Some(unit) => JsValue::string(orrery_js::string::from_units(&[unit])),
                    None => JsValue::Undefined,
                },
                None if key == "length" => JsValue::Number(orrery_js::string::len(s) as f64),
                None => method(key, &[STRING_METHODS, OBJECT_METHODS]),
            },
            _ => JsValue::Undefined,
        }
    }

    /// The JSON value `JSON.stringify` would write, or `None` where it writes nothing at all:
    /// an `undefined` property is left out, and inside an array it is `null`.
    pub fn to_json(&self) -> Option<Value> {
        Some(match self {
            JsValue::Undefined | JsValue::Method(_) => return None,
            JsValue::Null => Value::Null,
            JsValue::Bool(b) => Value::Bool(*b),
            JsValue::Number(n) => orrery_js::json::number(*n),
            JsValue::String(s) => Value::String(s.to_string()),
            JsValue::Array(items) => Value::Array(items.iter().map(|v| v.to_json().unwrap_or(Value::Null)).collect()),
            JsValue::Object(entries) => Value::Object(
                entries
                    .iter()
                    .filter_map(|(k, v)| v.to_json().map(|v| (k.to_string(), v)))
                    .collect(),
            ),
            JsValue::Host(object) => {
                // `JSON.stringify` asks every object for one, and none here has it.
                object.get("toJSON");
                let own = self.entries().into_iter();
                Value::Object(own.filter_map(|(k, v)| Some((k.to_string(), v.to_json()?))).collect())
            }
        })
    }

    /// The value as a run's state keeps it: JSON, with [`Exotic`] standing in for `undefined` and for
    /// numbers that JSON has no form for. `JsValue::from` reads it back as it was.
    pub fn to_value(&self) -> Value {
        match self {
            JsValue::Undefined | JsValue::Method(_) => Exotic::Undefined.into_value(),
            JsValue::Number(n) if n.is_nan() => Exotic::NaN.into_value(),
            JsValue::Number(n) if *n == f64::INFINITY => Exotic::Infinity.into_value(),
            JsValue::Number(n) if *n == f64::NEG_INFINITY => Exotic::NegativeInfinity.into_value(),
            JsValue::Array(items) => Value::Array(items.iter().map(JsValue::to_value).collect()),
            JsValue::Object(entries) => {
                let none = |value: &JsValue| matches!(value, JsValue::Undefined | JsValue::Method(_));
                let own = entries.iter().filter(|(_, value)| !none(value));
                Value::Object(own.map(|(name, value)| (name.to_string(), value.to_value())).collect())
            }
            plain => plain.to_json().unwrap_or_default(),
        }
    }

    /// `JSON.stringify(value)`; `None` is `undefined`.
    pub fn json_text(&self) -> Option<String> {
        self.to_json().map(|v| orrery_js::json::stringify(&v))
    }
}

/// `key` as an array index: canonical decimal, so `"01"` and `"-1"` are ordinary names.
fn array_index(key: &str) -> Option<usize> {
    let canonical =
        !key.is_empty() && key.bytes().all(|b| b.is_ascii_digit()) && (key.len() == 1 || !key.starts_with('0'));
    if canonical { key.parse().ok() } else { None }
}

fn method(key: &str, prototypes: &[&[&'static str]]) -> JsValue {
    prototypes
        .iter()
        .find_map(|names| names.iter().find(|name| **name == key))
        .map_or(JsValue::Undefined, |name| JsValue::Method(name))
}

/// What `object[key]` is when the object has no such property of its own.
pub fn inherited(key: &str) -> JsValue {
    method(key, &[OBJECT_METHODS])
}

/// `key in object` for one an ordinary object only inherits.
pub fn inherits(key: &str) -> bool {
    matches!(key, "__proto__" | "constructor") || OBJECT_METHODS.contains(&key)
}

/// `Object.prototype`, without the two names no expression may read.
pub(super) const OBJECT_METHODS: &[&str] = &[
    "__defineGetter__",
    "__defineSetter__",
    "hasOwnProperty",
    "__lookupGetter__",
    "__lookupSetter__",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toString",
    "valueOf",
    "toLocaleString",
];

const ARRAY_METHODS: &[&str] = &[
    "at",
    "concat",
    "copyWithin",
    "fill",
    "find",
    "findIndex",
    "findLast",
    "findLastIndex",
    "lastIndexOf",
    "pop",
    "push",
    "reverse",
    "shift",
    "unshift",
    "slice",
    "sort",
    "splice",
    "includes",
    "indexOf",
    "join",
    "keys",
    "entries",
    "values",
    "forEach",
    "filter",
    "flat",
    "flatMap",
    "map",
    "every",
    "some",
    "reduce",
    "reduceRight",
    "toReversed",
    "toSorted",
    "toSpliced",
    "with",
];

const STRING_METHODS: &[&str] = &[
    "anchor",
    "at",
    "big",
    "blink",
    "bold",
    "charAt",
    "charCodeAt",
    "codePointAt",
    "concat",
    "endsWith",
    "fontcolor",
    "fontsize",
    "fixed",
    "includes",
    "indexOf",
    "italics",
    "lastIndexOf",
    "link",
    "localeCompare",
    "match",
    "matchAll",
    "normalize",
    "padEnd",
    "padStart",
    "repeat",
    "replace",
    "replaceAll",
    "search",
    "slice",
    "small",
    "split",
    "strike",
    "sub",
    "substr",
    "substring",
    "sup",
    "startsWith",
    "trim",
    "trimStart",
    "trimLeft",
    "trimEnd",
    "trimRight",
    "toLocaleLowerCase",
    "toLocaleUpperCase",
    "toLowerCase",
    "toUpperCase",
    "isWellFormed",
    "toWellFormed",
];

impl From<&Value> for JsValue {
    fn from(value: &Value) -> Self {
        match value {
            Value::Null => JsValue::Null,
            Value::Bool(b) => JsValue::Bool(*b),
            Value::Number(n) => JsValue::Number(n.as_f64().unwrap_or(f64::NAN)),
            Value::String(s) => JsValue::string(s.as_str()),
            Value::Array(items) => JsValue::array(items.iter().map(JsValue::from)),
            Value::Object(entries) => match Exotic::of(value) {
                Some(Exotic::Undefined) => JsValue::Undefined,
                Some(Exotic::NaN) => JsValue::Number(f64::NAN),
                Some(Exotic::Infinity) => JsValue::Number(f64::INFINITY),
                Some(Exotic::NegativeInfinity) => JsValue::Number(f64::NEG_INFINITY),
                // What is in a `Date` or a `Set` is no property of it, and is not known here.
                Some(Exotic::Instance(_)) => JsValue::from(&Map::new()),
                None => JsValue::from(entries),
            },
        }
    }
}

impl From<Value> for JsValue {
    fn from(value: Value) -> Self {
        JsValue::from(&value)
    }
}

impl From<Cow<'_, Value>> for JsValue {
    fn from(value: Cow<'_, Value>) -> Self {
        JsValue::from(&*value)
    }
}

impl From<&Map<String, Value>> for JsValue {
    fn from(entries: &Map<String, Value>) -> Self {
        JsValue::object(entries.iter().map(|(k, v)| (k.as_str(), JsValue::from(v))))
    }
}

impl From<&str> for JsValue {
    fn from(s: &str) -> Self {
        JsValue::string(s)
    }
}

impl From<String> for JsValue {
    fn from(s: String) -> Self {
        JsValue::string(s)
    }
}

impl From<bool> for JsValue {
    fn from(b: bool) -> Self {
        JsValue::Bool(b)
    }
}

impl From<f64> for JsValue {
    fn from(n: f64) -> Self {
        JsValue::Number(n)
    }
}

impl From<usize> for JsValue {
    fn from(n: usize) -> Self {
        JsValue::Number(n as f64)
    }
}

impl<T: Into<JsValue>> From<Option<T>> for JsValue {
    /// An absent optional field reads as `undefined`.
    fn from(value: Option<T>) -> Self {
        value.map_or(JsValue::Undefined, Into::into)
    }
}

/// Structural, with `NaN` equal to itself: what a test's `toEqual` checks, never what `==` means
/// in an expression.
impl PartialEq for JsValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (JsValue::Number(a), JsValue::Number(b)) => a == b || (a.is_nan() && b.is_nan()),
            (JsValue::Array(a), JsValue::Array(b)) => a == b,
            (JsValue::Object(a), JsValue::Object(b)) => a == b,
            _ => self.strict_eq(other),
        }
    }
}

impl fmt::Debug for JsValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JsValue::Undefined => f.write_str("undefined"),
            JsValue::Null => f.write_str("null"),
            JsValue::Bool(b) => write!(f, "{b}"),
            JsValue::Number(n) => f.write_str(&orrery_js::number::to_string(*n)),
            JsValue::String(s) => write!(f, "{s:?}"),
            JsValue::Array(items) => f.debug_list().entries(items.iter()).finish(),
            JsValue::Object(entries) => f.debug_map().entries(entries.iter()).finish(),
            JsValue::Host(object) => f.debug_set().entries(object.keys()).finish(),
            JsValue::Method(name) => write!(f, "[Function: {name}]"),
        }
    }
}

/// A `TypeError` or `RangeError` a built-in throws.
pub(super) fn js_error(message: &str) -> OrreryError {
    OrreryError::plain(message)
}
