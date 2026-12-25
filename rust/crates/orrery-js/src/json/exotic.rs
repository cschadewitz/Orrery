use std::hash::{BuildHasher as _, Hasher as _, RandomState};
use std::sync::LazyLock;

use super::{Map, Value};

/// The one key of an object that stands for a value JSON has no form for. It is another one in each
/// process, so no JSON from outside can hold it and pass for such a value.
pub(super) static KEY: LazyLock<String> = LazyLock::new(|| {
    let random = || RandomState::new().build_hasher().finish();
    format!("\u{10f800}js {:016x}{:016x}", random(), random())
});

/// A JavaScript value that JSON text cannot hold but a YAML file can produce, such as `.nan` or a
/// `!!timestamp`. The validation runtime names it in messages as Zod does ("received NaN").
///
/// [`Exotic::into_value`] hides it in a [`Value`], so code that only passes values along needs no
/// second value type. [`super::stringify`] writes what `JSON.stringify` would inside an array: `null`, and
/// for an object of a class what [`Exotic::instance`] was told of it.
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
    /// An object with a class of its own: what `JSON.stringify` writes for it, and what tells it from another
    /// of its class where that does not say. Two of them are equal when both are.
    pub fn instance(class: &str, json: Value, held: Value) -> Value {
        let told = Value::Array(vec![Value::String(format!("#{class}")), json, held]);
        Value::Object(Map::from_iter([(KEY.clone(), told)]))
    }

    pub fn into_value(self) -> Value {
        let name = match self {
            Self::Undefined => "undefined".to_owned(),
            Self::NaN => "NaN".to_owned(),
            Self::Infinity => "Infinity".to_owned(),
            Self::NegativeInfinity => "-Infinity".to_owned(),
            Self::Instance(name) => format!("#{name}"),
        };
        Value::Object(Map::from_iter([(KEY.clone(), Value::String(name))]))
    }

    /// The value this one stands for, if it is not plain JSON.
    pub fn of(value: &Value) -> Option<Self> {
        let map = value.as_object()?;
        if map.len() != 1 {
            return None;
        }
        let told = map.get(KEY.as_str())?;
        Some(match told.as_str().or_else(|| told.get(0)?.as_str())? {
            "undefined" => Self::Undefined,
            "NaN" => Self::NaN,
            "Infinity" => Self::Infinity,
            "-Infinity" => Self::NegativeInfinity,
            name => Self::Instance(name.strip_prefix('#')?.to_owned()),
        })
    }

    /// `Object.fromEntries(Object.entries(value))` of an object with a class: the bytes of a `Buffer` by their
    /// places, and nothing of the others.
    pub fn own_fields(value: &Value) -> Option<Map<String, Value>> {
        let Self::Instance(class) = Self::of(value)? else {
            return None;
        };
        let bytes = value[KEY.as_str()].get(1).and_then(|json| json.get("data")?.as_array());
        Some(match bytes {
            Some(bytes) if class == "Buffer" => {
                let fields = bytes.iter().enumerate();
                fields.map(|(at, byte)| (at.to_string(), byte.clone())).collect()
            }
            _ => Map::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::{json, parse, stringify};

    #[test]
    fn an_exotic_value_is_read_back_and_written_as_null() {
        let value = json!([
            Exotic::Undefined.into_value(),
            Exotic::Instance("Date".to_owned()).into_value()
        ]);
        assert_eq!(Exotic::of(&value[0]), Some(Exotic::Undefined));
        assert_eq!(Exotic::of(&value[1]), Some(Exotic::Instance("Date".to_owned())));
        assert_eq!(stringify(&value), "[null,null]");
    }

    #[test]
    fn an_object_with_a_class_is_written_as_it_was_told_and_differs_by_what_it_holds() {
        let date = |at: &str| Exotic::instance("Date", at.into(), Value::Null);
        let set = |items: Value| Exotic::instance("Set", json!({}), items);
        assert_eq!(Exotic::of(&date("2026")), Some(Exotic::Instance("Date".to_owned())));
        assert_ne!(date("2026"), date("2027"));
        assert_ne!(set(json!(["a"])), set(json!(["b"])));
        let bytes = Exotic::instance("Buffer", json!({ "type": "Buffer", "data": [104, 105] }), Value::Null);
        let value = json!({ "when": date("2026"), "set": set(json!(["a"])), "bytes": bytes });
        assert_eq!(
            stringify(&value),
            r#"{"when":"2026","set":{},"bytes":{"type":"Buffer","data":[104,105]}}"#
        );
        assert_eq!(
            crate::json::stringify_indent(&json!([bytes]), 2),
            crate::json::stringify_indent(&json!([{ "type": "Buffer", "data": [104, 105] }]), 2)
        );
        assert_eq!(json!(Exotic::own_fields(&bytes)), json!({ "0": 104, "1": 105 }));
        assert_eq!(json!(Exotic::own_fields(&date("2026"))), json!({}));
        assert_eq!(Exotic::own_fields(&json!({})), None);
    }

    #[test]
    fn json_from_outside_cannot_spell_one() {
        for text in [
            r#"{"\ud800js":"undefined"}"#,
            r##"{"\ud800js":"#Date"}"##,
            r#"{"\ud800js 0":"NaN"}"#,
        ] {
            let value = parse(text).unwrap();
            assert_eq!(Exotic::of(&value), None);
            assert_eq!(stringify(&value), text);
        }
    }
}
