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
        Value::Object(Map::from_iter([(KEY.clone(), Value::String(name))]))
    }

    /// The value this one stands for, if it is not plain JSON.
    pub fn of(value: &Value) -> Option<Self> {
        let map = value.as_object()?;
        if map.len() != 1 {
            return None;
        }
        Some(match map.get(KEY.as_str())?.as_str()? {
            "undefined" => Self::Undefined,
            "NaN" => Self::NaN,
            "Infinity" => Self::Infinity,
            "-Infinity" => Self::NegativeInfinity,
            name => Self::Instance(name.strip_prefix('#')?.to_owned()),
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
