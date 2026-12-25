//! The functions of packages/core/src/model/tool-telemetry.ts: bounding what an agent reported before
//! anything else is done with it, and cutting a text field as it is stored.

use orrery_js::string;
use serde_json::Value;

use crate::{AGENT_REPORT_INGRESS, ReportOmission, TelemetryText};

/// `value` when it is within [`AGENT_REPORT_INGRESS`], or why it was left out (#1145). The walk stops as
/// soon as a bound is passed, so its cost is bounded by the bounds, never by the value.
///
/// The TypeScript also replaces what is not plain JSON data. A `Value` holds nothing else.
pub fn bounded_report_value(value: Value) -> Result<Value, ReportOmission> {
    fn charge(budget: &mut i64, cost: usize) -> Result<(), ReportOmission> {
        *budget -= cost as i64;
        if *budget < 0 {
            Err(ReportOmission::TooLarge)
        } else {
            Ok(())
        }
    }
    fn visit(value: &Value, depth: i64, budget: &mut i64) -> Result<(), ReportOmission> {
        if depth > AGENT_REPORT_INGRESS.depth {
            return Err(ReportOmission::TooDeep);
        }
        match value {
            Value::String(text) => charge(budget, string::len(text)),
            Value::Array(items) => {
                charge(budget, items.len())?;
                items.iter().try_for_each(|item| visit(item, depth + 1, budget))
            }
            Value::Object(fields) => fields.iter().try_for_each(|(key, field)| {
                // Charged before the field is visited, so a wide object stops at the bound.
                charge(budget, string::len(key) + 1)?;
                visit(field, depth + 1, budget)
            }),
            Value::Null | Value::Bool(_) | Value::Number(_) => Ok(()),
        }
    }
    visit(&value, 0, &mut { AGENT_REPORT_INGRESS.chars })?;
    Ok(value)
}

/// A string within [`AGENT_REPORT_INGRESS`], or its omission: checked by length only.
pub fn bounded_report_text(value: String) -> Result<String, ReportOmission> {
    if string::len(&value) as i64 > AGENT_REPORT_INGRESS.chars {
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
