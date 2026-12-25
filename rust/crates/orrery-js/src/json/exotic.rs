use super::{Map, Value};

/// The one key of an object that stands for a value JSON has no form for.
///
/// It begins with the two halves of a pair, each as its stand-in. No JavaScript string has that: halves
/// that meet are one character, and [`super::parse`] joins them. So no text from outside can hold this
/// key, however it is spelled.
pub(super) const KEY: &str = "\u{10f800}\u{10fc00}js";

/// A JavaScript value that JSON text cannot hold but a YAML file can produce, such as `.nan` or a
/// `!!timestamp`. The validation runtime names it in messages as Zod does ("received NaN").
///
/// [`Exotic::into_value`] hides it in a [`Value`], so code that only passes values along needs no
/// second value type. [`super::stringify`] writes what `JSON.stringify` would inside an array: `null`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Exotic {
    Undefined,
    NaN,
    Infinity,
    NegativeInfinity,
    /// An object with a class of its own: `Date`, `Map`, `Set`, `Buffer`. Holds the class's name.
    Instance(String),
}

impl Exotic {
    pub fn into_value(self) -> Value {
        let name = match self {
            Self::Undefined => "undefined".to_owned(),
            Self::NaN => "NaN".to_owned(),
            Self::Infinity => "Infinity".to_owned(),
            Self::NegativeInfinity => "-Infinity".to_owned(),
            Self::Instance(name) => format!("#{name}"),
        };
        Value::Object(Map::from_iter([(KEY.to_owned(), Value::String(name))]))
    }

    /// The value this one stands for, if it is not plain JSON.
    pub fn of(value: &Value) -> Option<Self> {
        let map = value.as_object()?;
        if map.len() != 1 {
            return None;
        }
        Some(match map.get(KEY)?.as_str()? {
            "undefined" => Self::Undefined,
            "NaN" => Self::NaN,
            "Infinity" => Self::Infinity,
            "-Infinity" => Self::NegativeInfinity,
            name => Self::Instance(name.strip_prefix('#')?.to_owned()),
        })
    }
}
