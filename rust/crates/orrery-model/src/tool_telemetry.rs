//! The functions of packages/core/src/model/tool-telemetry.ts: bounding what an agent reported before
//! anything else is done with it, and cutting a text field as it is stored.

use std::borrow::Borrow;

use orrery_js::json::Exotic;
use orrery_js::string;
use serde_json::{Map, Value};

use crate::{AGENT_REPORT_INGRESS, ReportOmission, TelemetryText};

/// `value` as plain JSON data within [`AGENT_REPORT_INGRESS`], or why it was left out (#1145). The walk
/// copies as it goes and stops as soon as a bound is passed, so its cost is bounded by the bounds, never
/// by the value. Anything that is not plain data (a class instance, a non-finite number) is replaced by a
/// short marker, so that serializing the result yields exactly what redaction saw.
pub fn bounded_report_value(value: impl Borrow<Value>) -> Result<Value, ReportOmission> {
    Budget(AGENT_REPORT_INGRESS.chars).visit(value.borrow(), 0)
}

/// The characters a reported value may still take.
struct Budget(i64);

impl Budget {
    fn spend(&mut self, chars: usize) -> Result<(), ReportOmission> {
        self.0 -= chars as i64;
        if self.0 < 0 {
            Err(ReportOmission::TooLarge)
        } else {
            Ok(())
        }
    }

    fn visit(&mut self, value: &Value, depth: i64) -> Result<Value, ReportOmission> {
        if depth > AGENT_REPORT_INGRESS.depth {
            return Err(ReportOmission::TooDeep);
        }
        if let Some(exotic) = Exotic::of(value) {
            return Ok(match exotic {
                Exotic::Undefined => Value::Null,
                Exotic::NaN | Exotic::Infinity | Exotic::NegativeInfinity => "[non-finite number]".into(),
                Exotic::Instance(_) => "[not plain data]".into(),
            });
        }
        match value {
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
            Value::String(text) => self.spend(string::len(text))?,
            Value::Array(items) => {
                self.spend(items.len())?;
                let items = items.iter().map(|item| self.visit(item, depth + 1));
                return items.collect::<Result<_, _>>().map(Value::Array);
            }
            Value::Object(fields) => {
                let mut copy = Map::new();
                // Key by key, charged before each is visited, so a wide object stops at the bound.
                for (key, field) in fields {
                    self.spend(string::len(key) + 1)?;
                    copy.insert(key.clone(), self.visit(field, depth + 1)?);
                }
                return Ok(Value::Object(copy));
            }
        }
        Ok(value.clone())
    }
}

/// A string within [`AGENT_REPORT_INGRESS`], or its omission: checked by length only.
pub fn bounded_report_text<T: AsRef<str>>(value: T) -> Result<T, ReportOmission> {
    if string::len(value.as_ref()) as i64 > AGENT_REPORT_INGRESS.chars {
        Err(ReportOmission::TooLarge)
    } else {
        Ok(value)
    }
}

/// `value` cut to `max` characters, with the length it had.
pub fn telemetry_text(value: &str, max: i64) -> TelemetryText {
    let length = string::len(value) as i64;
    TelemetryText {
        text: if length > max {
            string::slice(value, 0, Some(max as isize))
        } else {
            value.to_owned()
        },
        length,
    }
}

#[cfg(test)]
mod tests {
    use orrery_vectors::Answer;
    use serde::Deserialize;
    use serde_json::json;

    use super::*;

    fn left_out(why: ReportOmission) -> Answer {
        Answer::json(&json!({ "omitted": why }))
    }

    /// `[…[1]…]`, `depth` lists deep.
    fn nested(depth: usize) -> Value {
        (0..depth).fold(json!(1), |inner, _| json!([inner]))
    }

    #[test]
    fn bounds_and_cuts_match_the_typescript() {
        /// What to build: too large to write out in the vectors.
        #[derive(Deserialize)]
        #[serde(rename_all = "kebab-case")]
        enum Build {
            Value(Value),
            Text(usize),
            List(usize),
            Keys(usize),
            Nested(usize),
        }
        orrery_vectors::load("model/tool-telemetry.value").check(|case| {
            let value = match case.input() {
                Build::Value(value) => value,
                Build::Text(length) => json!({ "a": "é".repeat(length) }),
                Build::List(length) => json!(vec![1; length]),
                Build::Keys(count) => (0..count).map(|i| (format!("key{i}"), json!(i))).collect(),
                Build::Nested(depth) => nested(depth),
            };
            match bounded_report_value(value) {
                Ok(value) if string::len(&orrery_js::json::stringify(&value)) > 1_000 => Answer::json("kept"),
                Ok(value) => Answer::json(&json!({ "value": value })),
                Err(why) => left_out(why),
            }
        });
        orrery_vectors::load("model/tool-telemetry.text").check(|case| {
            match bounded_report_text("x".repeat(case.input())) {
                Ok(_) => Answer::json("kept"),
                Err(why) => left_out(why),
            }
        });
        #[derive(Deserialize)]
        struct Cut {
            value: String,
            max: i64,
        }
        orrery_vectors::load("model/tool-telemetry.cut").check(|case| {
            let Cut { value, max } = case.input();
            Answer::json(&telemetry_text(&value, max))
        });
    }
}
