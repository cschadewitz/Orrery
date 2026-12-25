//! The data a plugin restores itself from: bounded, and nothing but JSON. From packages/engine/src/plugin.ts.
//!
//! Piece: HOOKS.

use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_js::json::{Exotic, Map, Value, number, quote, stringify};
use orrery_js::string;
use orrery_schema::RefineCtx;

/// Stable non-secret diagnostic; never propagate plugin exceptions or descriptor values.
pub fn plugin_restoration_refusal(reason: &str) -> OrreryError {
    OrreryError::new(
        ErrorCode::RunState,
        format!("plugin restoration refused: {reason}; use a compatible installation or the original process"),
    )
    .with_details(json!({ "pluginRestorationReason": reason }))
}

/// The bounds shared by capture, protected-record parsing and every recovery path.
const MOST_VALUES: usize = 4096;
const MOST_BYTES: usize = 65_536;
const DEEPEST: usize = 32;

/// Reads `raw` as restoration data: an object of at most 4,096 values, 32 levels and 64 KiB.
pub fn read_plugin_restoration_data(raw: &Value) -> Result<Map<String, Value>> {
    let mut left = Bounds {
        values: MOST_VALUES,
        bytes: MOST_BYTES,
    };
    let copy = left.visit(raw, 0);
    match copy {
        Some(Value::Object(data)) => Ok(data),
        _ => Err(plugin_restoration_refusal("invalid_descriptor")),
    }
}

/// `PluginRestorationDataSchema`.
pub fn check_plugin_restoration_data(raw: Value, ctx: &mut RefineCtx) -> Value {
    read_plugin_restoration_data(&raw).map_or_else(
        |_| {
            ctx.add_message("invalid plugin restoration descriptor");
            Value::Null
        },
        Value::Object,
    )
}

/// What the data may still take. `None` means that it takes more.
struct Bounds {
    values: usize,
    bytes: usize,
}

impl Bounds {
    fn spend(&mut self, bytes: usize) -> Option<()> {
        self.bytes = self.bytes.checked_sub(bytes)?;
        Some(())
    }

    fn string(&mut self, text: &str) -> Option<()> {
        // A giant text is refused before escaping can make an even larger one.
        if string::len(text) > MOST_BYTES {
            return None;
        }
        self.spend(quote(text).len())
    }

    /// The value as `JSON.parse(JSON.stringify(value))` has it, and its size counted.
    fn visit(&mut self, value: &Value, depth: usize) -> Option<Value> {
        self.values = self.values.checked_sub(1)?;
        if depth > DEEPEST || Exotic::of(value).is_some() {
            return None;
        }
        match value {
            Value::String(text) => self.string(text)?,
            Value::Null | Value::Bool(_) => self.spend(stringify(value).len())?,
            Value::Number(given) => {
                let plain = number(given.as_f64()?);
                self.spend(stringify(&plain).len())?;
                return Some(plain);
            }
            Value::Array(items) => {
                if items.len() > self.values {
                    return None;
                }
                self.spend(2 + items.len().saturating_sub(1))?;
                let copy = items.iter().map(|item| self.visit(item, depth + 1));
                return copy.collect::<Option<_>>().map(Value::Array);
            }
            Value::Object(fields) => {
                if fields.len() > self.values {
                    return None;
                }
                self.spend(2 + fields.len().saturating_sub(1))?;
                let mut copy = Map::new();
                for (key, field) in fields {
                    self.string(key)?;
                    self.spend(1)?;
                    copy.insert(key.clone(), self.visit(field, depth + 1)?);
                }
                return Some(Value::Object(copy));
            }
        }
        Some(value.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reads(value: &Value) -> bool {
        read_plugin_restoration_data(value).is_ok()
    }

    fn nested(levels: usize) -> Value {
        (0..levels).fold(json!(1), |inner, _| json!({ "a": inner }))
    }

    #[test]
    fn bounds_the_depth_the_count_and_the_bytes() {
        assert!(reads(&nested(32)));
        assert!(!reads(&nested(33)));
        // The object is a value too.
        assert!(reads(&json!({ "a": vec![0; 4094] })));
        assert!(!reads(&json!({ "a": vec![0; 4095] })));
        // `{"a":""}` is 8 bytes, and é is two.
        assert!(reads(&json!({ "a": "é".repeat(32_764) })));
        assert!(!reads(&json!({ "a": "é".repeat(32_765) })));
    }

    #[test]
    fn takes_nothing_but_an_object_of_json() {
        for value in [
            json!([]),
            json!("a"),
            json!(null),
            json!({ "a": Exotic::Undefined.into_value() }),
        ] {
            assert!(!reads(&value), "{value}");
        }
        let error = read_plugin_restoration_data(&json!(1)).unwrap_err();
        assert_eq!(
            error.to_string(),
            "plugin restoration refused: invalid_descriptor; use a compatible installation or the original process",
        );
    }
}
