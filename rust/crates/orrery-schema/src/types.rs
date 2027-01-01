//! What the generated types need to read and write themselves.
//!
//! A generated type reads a value that its schema has already accepted, so an error here means that
//! the value came from somewhere else.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use orrery_js::json::{self, Map, Value};
use serde::de::{DeserializeOwned, Error};
use serde::{Deserialize, Deserializer};

use crate::graph::{Graph, Schema};

/// Declares an enum whose values are strings.
#[macro_export]
macro_rules! string_enum {
    ($(#[$meta:meta])* $vis:vis enum $name:ident { $($(#[$inner:meta])* $variant:ident = $text:literal),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        $vis enum $name { $($(#[$inner])* $variant),* }

        impl $name {
            /// Every value, in the order the schema lists them.
            pub const ALL: &'static [Self] = &[$(Self::$variant),*];

            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),* }
            }

            pub fn parse(text: &str) -> Option<Self> {
                match text { $($text => Some(Self::$variant),)* _ => None }
            }
        }

        impl ::std::fmt::Display for $name {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                f.pad(self.as_str())
            }
        }

        impl ::std::str::FromStr for $name {
            type Err = $crate::types::UnknownValue;

            fn from_str(text: &str) -> ::std::result::Result<Self, Self::Err> {
                Self::parse(text).ok_or($crate::types::UnknownValue(stringify!($name)))
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                self.as_str()
            }
        }

        impl PartialEq<str> for $name {
            fn eq(&self, other: &str) -> bool {
                self.as_str() == other
            }
        }

        impl PartialEq<&str> for $name {
            fn eq(&self, other: &&str) -> bool {
                self.as_str() == *other
            }
        }

        impl ::serde::Serialize for $name {
            fn serialize<S: ::serde::Serializer>(&self, serializer: S) -> ::std::result::Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> ::serde::Deserialize<'de> for $name {
            fn deserialize<D: ::serde::Deserializer<'de>>(deserializer: D) -> ::std::result::Result<Self, D::Error> {
                $crate::types::string_value(deserializer, stringify!($name), Self::parse)
            }
        }
    };
}

/// A string that is no value of the enum named here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnknownValue(pub &'static str);

impl std::fmt::Display for UnknownValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "not a {}", self.0)
    }
}

impl std::error::Error for UnknownValue {}

/// Reads one of an enum's strings.
pub fn string_value<'de, T, D: Deserializer<'de>>(
    deserializer: D,
    name: &str,
    parse: fn(&str) -> Option<T>,
) -> Result<T, D::Error> {
    let text = std::borrow::Cow::<str>::deserialize(deserializer)?;
    parse(&text).ok_or_else(|| D::Error::custom(format_args!("{text:?} is not a {name}")))
}

/// Reads a value as a type.
pub fn read<T: DeserializeOwned, E: Error>(value: Value) -> Result<T, E> {
    json::from_value(value).map_err(E::custom)
}

/// Reads a value as a type and leaves the value, for a union that tries its variants.
pub fn attempt<T: DeserializeOwned>(value: &Value) -> Result<T, serde_json::Error> {
    T::deserialize(value)
}

/// Whether a value is an object with none but these keys.
pub fn only(value: &Value, keys: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|object| object.keys().all(|key| keys.contains(&key.as_str())))
}

pub fn unknown_tag<E: Error>(name: &str, tag: &str, value: &Value) -> E {
    match value.get(tag) {
        None => E::custom(format_args!("a {name} without {tag:?}")),
        Some(found) => E::custom(format_args!("{found} is not the {tag:?} of a {name}")),
    }
}

pub fn no_variant<E: Error>(name: &str) -> E {
    E::custom(format_args!("the value is no variant of {name}"))
}

/// An optional field that can hold any JSON value: `null` is a value, not a missing field.
pub fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

/// An object taken apart field by field.
pub struct Parts {
    name: &'static str,
    fields: Map<String, Value>,
}

impl Parts {
    pub fn new<'de, D: Deserializer<'de>>(name: &'static str, deserializer: D) -> Result<Self, D::Error> {
        let fields = Map::deserialize(deserializer)?;
        Ok(Self { name, fields })
    }

    pub fn required<T: DeserializeOwned, E: Error>(&mut self, key: &str) -> Result<T, E> {
        let value = self.fields.get_mut(key).map(Value::take);
        let value = value.ok_or_else(|| E::custom(format_args!("a {} without {key:?}", self.name)))?;
        read(value)
    }

    pub fn optional<T: DeserializeOwned, E: Error>(&mut self, key: &str) -> Result<Option<T>, E> {
        self.fields.get_mut(key).map(|value| read(value.take())).transpose()
    }

    /// The value of a field, `null` when it is missing.
    pub fn value(&mut self, key: &str) -> Value {
        self.fields.get_mut(key).map(Value::take).unwrap_or_default()
    }
}

/// Reads a value as a type and writes it again: for the test of a crate's generated types.
pub type Again = fn(Value) -> Result<Value, serde_json::Error>;

pub fn again<T: DeserializeOwned + serde::Serialize>(value: Value) -> Result<Value, serde_json::Error> {
    Ok(json::to_value(&json::from_value::<T>(value)?))
}

/// The values for a crate's schemas: from the folder that `variable` names, or from `rust/vectors/<folder>`.
fn vectors(graph: &Graph, variable: &str, folder: &str) -> Option<String> {
    let folder = std::env::var_os(variable).map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vectors").join(folder),
        PathBuf::from,
    );
    std::fs::read_to_string(folder.join(format!("{}.jsonl", graph.name()))).ok()
}

fn report(graph: &Graph, mut wrong: Vec<String>) {
    wrong.sort_by_key(String::len);
    wrong.dedup();
    let shown = wrong.iter().take(8).cloned().collect::<Vec<_>>().join("\n");
    assert!(wrong.is_empty(), "{}: {} values\n{shown}", graph.name(), wrong.len());
}

/// Repeats what Zod made of the values in `rust/vectors/schema-functions`, with the crate's own functions.
/// Panics if a schema answers anything else.
pub fn answers(graph: &'static Graph) {
    let Some(text) = vectors(graph, "ORRERY_SCHEMA_FUNCTION_VECTORS", "schema-functions") else {
        return;
    };
    let mut wrong = Vec::new();
    for line in text.lines().filter_map(|line| json::parse(line).ok()) {
        let id = line[0].as_u64().unwrap_or_default() as u32;
        let result = Schema::at(graph, id).safe_parse(&line[1]);
        let text = match &result {
            Ok(value) => json::stringify(value),
            Err(error) => error.to_string(),
        };
        if line[2] != result.is_ok() || line[3] != text {
            wrong.push(format!(
                "line {id} of the graph\n  input {}\n  Zod   {}\n  Rust  {text}",
                json::stringify(&line[1]),
                line[3].as_str().unwrap_or_default(),
            ));
        }
    }
    report(graph, wrong);
}

/// Puts the values in `rust/vectors/schema` through each type of a crate, and panics if one comes out as
/// anything but what the schema made of it.
pub fn check(graph: &'static Graph, types: &[(&str, u32, Again)]) {
    let Some(text) = vectors(graph, "ORRERY_SCHEMA_VECTORS", "schema") else {
        return;
    };
    let types: HashMap<_, _> = types
        .iter()
        .map(|(name, line, again)| (*line, (*name, *again)))
        .collect();
    let mut wrong = Vec::new();
    for line in text.lines().filter_map(|line| json::parse(line).ok()) {
        let id = line[0].as_u64().unwrap_or_default() as u32;
        let Some((name, again)) = types.get(&id) else { continue };
        let Ok(value) = Schema::at(graph, id).safe_parse(&line[1]) else {
            continue;
        };
        let before = json::stringify(&value);
        let (after, equal) = match again(value.clone()) {
            // `==` on objects does not look at the order.
            Ok(after) => (json::stringify(&after), after == value),
            Err(error) => (error.to_string(), false),
        };
        // A custom node is an intersection with a loose object, so its schema leaves the keys it does not
        // name where they were. The type has them last.
        let moved = equal && before.contains(r#""type":"custom:"#);
        if before != after && !moved {
            wrong.push(format!("{name}\n  schema {before}\n  type   {after}"));
        }
    }
    report(graph, wrong);
}
