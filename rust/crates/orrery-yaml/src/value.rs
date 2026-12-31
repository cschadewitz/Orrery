//! JavaScript values, as a YAML file can produce them.
//!
//! This is wider than JSON: `.inf` and `.nan` are numbers, and explicit tags make dates, bytes,
//! sets and maps.

use crate::js;
use indexmap::IndexMap;
use orrery_js::json::{self, Exotic};
use orrery_js::number;

#[derive(Clone, Debug, Default)]
pub enum Value {
    Undefined,
    #[default]
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Value>),
    Object(Object),
    /// A `Date`: milliseconds since the epoch, `NaN` when invalid.
    Date(f64),
    /// A `Buffer`.
    Bytes(Vec<u8>),
    Set(Vec<Value>),
    Map(Vec<(Value, Value)>),
    /// The `Symbol("<<")` a YAML 1.1 merge key holds. No two are equal.
    MergeKey,
}

/// A plain JavaScript object: whole-number keys first, in order, then the others as they were added.
#[derive(Clone, Debug, Default)]
pub struct Object {
    entries: IndexMap<String, Value>,
    index_keys: usize,
}

impl Object {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.entries.get(key)
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut Value> {
        self.entries.get_mut(key)
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    /// `object[key] = value`: a key that is there keeps its place.
    pub fn insert(&mut self, key: impl Into<String>, value: impl Into<Value>) {
        let (key, value) = (key.into(), value.into());
        if let Some(slot) = self.entries.get_mut(&key) {
            *slot = value;
        } else if let Some(index) = json::array_index(&key) {
            let at = self
                .entries
                .keys()
                .take(self.index_keys)
                .position(|k| json::array_index(k).is_some_and(|other| other > index))
                .unwrap_or(self.index_keys);
            self.entries.shift_insert(at, key, value);
            self.index_keys += 1;
        } else {
            self.entries.insert(key, value);
        }
    }

    /// `delete object[key]`
    pub fn remove(&mut self, key: &str) -> Option<Value> {
        let removed = self.entries.shift_remove(key);
        if removed.is_some() && json::array_index(key).is_some() {
            self.index_keys -= 1;
        }
        removed
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (&String, &Value)> + ExactSizeIterator {
        self.entries.iter()
    }

    pub fn keys(&self) -> impl DoubleEndedIterator<Item = &String> + ExactSizeIterator {
        self.entries.keys()
    }

    pub fn values(&self) -> impl DoubleEndedIterator<Item = &Value> + ExactSizeIterator {
        self.entries.values()
    }
}

impl IntoIterator for Object {
    type Item = (String, Value);
    type IntoIter = indexmap::map::IntoIter<String, Value>;

    fn into_iter(self) -> Self::IntoIter {
        self.entries.into_iter()
    }
}

impl<K: Into<String>, V: Into<Value>> FromIterator<(K, V)> for Object {
    fn from_iter<T: IntoIterator<Item = (K, V)>>(iter: T) -> Self {
        let mut out = Self::new();
        for (key, value) in iter {
            out.insert(key, value);
        }
        out
    }
}

impl Value {
    pub fn is_undefined(&self) -> bool {
        matches!(self, Self::Undefined)
    }

    /// `value == null`
    pub fn is_nullish(&self) -> bool {
        matches!(self, Self::Undefined | Self::Null)
    }

    /// `typeof value === "object"`, `null` aside.
    pub fn is_object_like(&self) -> bool {
        matches!(
            self,
            Self::Array(_) | Self::Object(_) | Self::Date(_) | Self::Bytes(_) | Self::Set(_) | Self::Map(_)
        )
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Self::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&Object> {
        match self {
            Self::Object(o) => Some(o),
            _ => None,
        }
    }

    pub fn as_object_mut(&mut self) -> Option<&mut Object> {
        match self {
            Self::Object(o) => Some(o),
            _ => None,
        }
    }

    /// `value[key]` of a plain object; `None` for anything else and for a key that is not there.
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.as_object()?.get(key)
    }

    /// `Boolean(value)`
    pub fn is_truthy(&self) -> bool {
        match self {
            Self::Undefined | Self::Null => false,
            Self::Bool(b) => *b,
            Self::Number(n) => *n != 0.0 && !n.is_nan(),
            Self::String(s) => !s.is_empty(),
            _ => true,
        }
    }

    /// `typeof value`
    pub fn type_of(&self) -> &'static str {
        match self {
            Self::Undefined => "undefined",
            Self::Bool(_) => "boolean",
            Self::Number(_) => "number",
            Self::String(_) => "string",
            Self::MergeKey => "symbol",
            _ => "object",
        }
    }

    /// `a === b`. Two collections or dates are never the same object here.
    pub(crate) fn strict_equals(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Undefined, Self::Undefined) | (Self::Null, Self::Null) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Number(a), Self::Number(b)) => a == b,
            (Self::String(a), Self::String(b)) => a == b,
            _ => false,
        }
    }

    /// What a `Set`, a `Map` and `includes` call the same value.
    pub(crate) fn same_value_zero(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Number(a), Self::Number(b)) if a.is_nan() && b.is_nan() => true,
            _ => self.strict_equals(other),
        }
    }

    /// `String(value)`
    pub fn to_js_string(&self) -> String {
        match self {
            Self::Undefined => "undefined".to_owned(),
            Self::Null => "null".to_owned(),
            Self::Bool(b) => b.to_string(),
            Self::Number(n) => number::to_string(*n),
            Self::String(s) => s.clone(),
            Self::Array(items) => {
                let parts: Vec<String> = items
                    .iter()
                    .map(|item| {
                        if item.is_nullish() {
                            String::new()
                        } else {
                            item.to_js_string()
                        }
                    })
                    .collect();
                parts.join(",")
            }
            Self::Object(_) => "[object Object]".to_owned(),
            Self::Date(ms) => js::date_string(*ms),
            Self::Bytes(bytes) => String::from_utf8_lossy(bytes).into_owned(),
            Self::Set(_) => "[object Set]".to_owned(),
            Self::Map(_) => "[object Map]".to_owned(),
            Self::MergeKey => "Symbol(<<)".to_owned(),
        }
    }

    /// `Number(value)`
    pub(crate) fn to_number(&self) -> f64 {
        match self {
            Self::Null => 0.0,
            Self::Bool(b) => f64::from(u8::from(*b)),
            Self::Number(n) | Self::Date(n) => *n,
            Self::String(s) => number::from_string(s),
            Self::Array(_) => number::from_string(&self.to_js_string()),
            _ => f64::NAN,
        }
    }

    /// The value as `JSON.parse(JSON.stringify(value))` gives it back; `None` when `JSON.stringify`
    /// gives `undefined`. A number that is not finite becomes `null`.
    pub fn to_json(&self) -> Option<json::Value> {
        use json::Value as Json;
        Some(match self {
            Self::Undefined | Self::MergeKey => return None,
            Self::Null => Json::Null,
            Self::Bool(b) => Json::Bool(*b),
            Self::Number(n) => json::number(*n),
            Self::String(s) => Json::String(s.clone()),
            Self::Array(items) => Json::Array(items.iter().map(|v| v.to_json().unwrap_or(Json::Null)).collect()),
            Self::Object(o) => Json::Object(
                o.iter()
                    .filter_map(|(k, v)| v.to_json().map(|v| (k.clone(), v)))
                    .collect(),
            ),
            Self::Date(ms) => js::iso_string(*ms).map_or(Json::Null, Json::String),
            Self::Bytes(bytes) => {
                let mut out = json::Map::new();
                out.insert("type".to_owned(), Json::from("Buffer"));
                out.insert(
                    "data".to_owned(),
                    Json::Array(bytes.iter().map(|b| Json::from(*b)).collect()),
                );
                Json::Object(out)
            }
            Self::Set(_) | Self::Map(_) => Json::Object(json::Map::new()),
        })
    }

    /// The value as the validation runtime and the rest of the daemon carry it: JSON, with an
    /// [`Exotic`] in place of what JSON has no form for.
    pub fn into_json(self) -> json::Value {
        use json::Value as Json;
        let written = |value: &Self| value.to_json().unwrap_or(Json::Null);
        // Two of them are equal in whatever order they hold the same.
        let held = |class: &str, value: &Self, mut items: Vec<Json>| {
            items.sort_by_cached_key(Json::to_string);
            Exotic::instance(class, written(value), Json::Array(items))
        };
        let exotic = match self {
            Self::Undefined | Self::MergeKey => Exotic::Undefined,
            Self::Null => return Json::Null,
            Self::Bool(b) => return Json::Bool(b),
            Self::Number(n) if n.is_nan() => Exotic::NaN,
            Self::Number(f64::INFINITY) => Exotic::Infinity,
            Self::Number(f64::NEG_INFINITY) => Exotic::NegativeInfinity,
            Self::Number(n) => return json::number(n),
            Self::String(s) => return Json::String(s),
            Self::Array(items) => return Json::Array(items.into_iter().map(Self::into_json).collect()),
            Self::Object(o) => return Json::Object(o.into_iter().map(|(k, v)| (k, v.into_json())).collect()),
            Self::Date(_) => return Exotic::instance("Date", written(&self), Json::Null),
            Self::Bytes(_) => return Exotic::instance("Buffer", written(&self), Json::Null),
            Self::Set(ref items) => {
                return held("Set", &self, items.iter().cloned().map(Self::into_json).collect());
            }
            Self::Map(ref entries) => {
                let pairs = entries.iter().cloned();
                let pairs = pairs.map(|(key, value)| Json::from([key.into_json(), value.into_json()]));
                return held("Map", &self, pairs.collect());
            }
        };
        exotic.into_value()
    }
}

/// `isDeepStrictEqual`: key order does not count, `NaN` equals itself and `-0` is not `0`.
impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Undefined, Self::Undefined) | (Self::Null, Self::Null) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Number(a), Self::Number(b)) | (Self::Date(a), Self::Date(b)) => {
                (a.is_nan() && b.is_nan()) || (a == b && a.is_sign_negative() == b.is_sign_negative())
            }
            (Self::String(a), Self::String(b)) => a == b,
            (Self::Array(a), Self::Array(b)) => a == b,
            (Self::Object(a), Self::Object(b)) => a == b,
            (Self::Bytes(a), Self::Bytes(b)) => a == b,
            (Self::Set(a), Self::Set(b)) => a.len() == b.len() && a.iter().all(|v| b.contains(v)),
            (Self::Map(a), Self::Map(b)) => a.len() == b.len() && a.iter().all(|v| b.contains(v)),
            _ => false,
        }
    }
}

impl PartialEq for Object {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().all(|(k, v)| other.get(k).is_some_and(|o| v == o))
    }
}

impl From<bool> for Value {
    fn from(v: bool) -> Self {
        Self::Bool(v)
    }
}

impl From<f64> for Value {
    fn from(v: f64) -> Self {
        Self::Number(v)
    }
}

impl From<i32> for Value {
    fn from(v: i32) -> Self {
        Self::Number(f64::from(v))
    }
}

impl From<u32> for Value {
    fn from(v: u32) -> Self {
        Self::Number(f64::from(v))
    }
}

impl From<usize> for Value {
    fn from(v: usize) -> Self {
        Self::Number(v as f64)
    }
}

impl From<&str> for Value {
    fn from(v: &str) -> Self {
        Self::String(v.to_owned())
    }
}

impl From<String> for Value {
    fn from(v: String) -> Self {
        Self::String(v)
    }
}

impl From<&String> for Value {
    fn from(v: &String) -> Self {
        Self::String(v.clone())
    }
}

impl From<Object> for Value {
    fn from(v: Object) -> Self {
        Self::Object(v)
    }
}

impl<T: Into<Value>> From<Vec<T>> for Value {
    fn from(v: Vec<T>) -> Self {
        Self::Array(v.into_iter().map(Into::into).collect())
    }
}

/// `None` is `undefined`.
impl<T: Into<Value>> From<Option<T>> for Value {
    fn from(v: Option<T>) -> Self {
        v.map_or(Self::Undefined, Into::into)
    }
}

impl From<&json::Value> for Value {
    fn from(v: &json::Value) -> Self {
        use json::Value as Json;
        match v {
            Json::Null => Self::Null,
            Json::Bool(b) => Self::Bool(*b),
            Json::Number(n) => Self::Number(n.as_f64().unwrap_or(f64::NAN)),
            Json::String(s) => Self::String(s.clone()),
            Json::Array(items) => Self::Array(items.iter().map(Self::from).collect()),
            Json::Object(o) => match Exotic::of(v) {
                None => Self::Object(o.iter().map(|(k, v)| (k.clone(), Self::from(v))).collect()),
                Some(Exotic::Undefined) => Self::Undefined,
                Some(Exotic::NaN) => Self::Number(f64::NAN),
                Some(Exotic::Infinity) => Self::Number(f64::INFINITY),
                Some(Exotic::NegativeInfinity) => Self::Number(f64::NEG_INFINITY),
                // Its contents are not known here.
                Some(Exotic::Instance(_)) => Self::Object(Object::new()),
            },
        }
    }
}

impl From<json::Value> for Value {
    fn from(v: json::Value) -> Self {
        Self::from(&v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_number_keys_come_first() {
        let mut o = Object::new();
        for key in ["b", "10", "a", "2", "01", "4294967295"] {
            o.insert(key, 1);
        }
        assert_eq!(o.keys().collect::<Vec<_>>(), ["2", "10", "b", "a", "01", "4294967295"]);
        o.remove("2");
        o.insert("3", 1);
        assert_eq!(o.keys().collect::<Vec<_>>(), ["3", "10", "b", "a", "01", "4294967295"]);
    }

    #[test]
    fn equality_is_deep_and_strict() {
        let a = Value::from(json::json!({ "x": 1, "y": [null, "z"] }));
        let b = Value::from(json::json!({ "y": [null, "z"], "x": 1 }));
        assert_eq!(a, b);
        assert_ne!(Value::Number(0.0), Value::Number(-0.0));
        assert_eq!(Value::Number(f64::NAN), Value::Number(f64::NAN));
        assert_ne!(Value::Undefined, Value::Null);
    }

    #[test]
    fn sets_and_ordered_maps_are_equal_in_any_order_as_json_too() {
        for (text, other, equal) in [
            ("!!set { a, b }", "!!set { b, a }", true),
            ("!!set { a, .nan }", "!!set { .nan, a }", true),
            ("!!set { a, .nan }", "!!set { a, null }", false),
            ("!!omap [a: 1, b: 2]", "!!omap [b: 2, a: 1]", true),
            ("!!omap [a: 1, b: 2]", "!!omap [a: 2, b: 1]", false),
        ] {
            let [a, b] = [text, other].map(|text| crate::parse_value(text).unwrap());
            assert_eq!(a == b, equal, "{text}, {other}");
            assert_eq!(a.into_json() == b.into_json(), equal, "{text}, {other}");
        }
    }
}
