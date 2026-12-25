//! A step's output schema: whether it can be one, and whether an agent's answer fits it
//! (packages/core/src/model/artifact.ts). The types are generated.
//!
//! Piece: CORE.

use indexmap::IndexMap;
use orrery_base::OrreryError;
use orrery_js::json::{self, Value};
use orrery_js::string;
use orrery_schema::Schema;

/// `z.fromJSONSchema(schema)`
fn from_json_schema(schema: &IndexMap<String, Value>) -> Result<Schema, OrreryError> {
    let schema = schema.iter().map(|(key, value)| (key.clone(), value.clone()));
    orrery_schema::from_json_schema(&Value::Object(schema.collect()))
}

/// Why `schema` cannot be a step's output schema, or `None` when it can.
pub fn step_output_schema_problem(schema: &IndexMap<String, Value>) -> Option<String> {
    if schema.get("type").and_then(Value::as_str) != Some("object") {
        return Some("the output schema's root must be 'type: object'".to_owned());
    }
    let error = from_json_schema(schema).err()?;
    Some(format!(
        "the output schema is not a JSON Schema Orrery can check: {}",
        error.message()
    ))
}

/// Checks an agent's final answer against a step's output schema: the parsed value, or why it does not
/// match (not JSON, or JSON of another shape).
pub fn check_step_output(schema: &IndexMap<String, Value>, answer: Option<&str>) -> Result<StepAnswer, OrreryError> {
    let problem = |text: &str| Ok(StepAnswer::Problem(text.to_owned()));
    let Some(answer) = answer.filter(|answer| !string::trim(answer).is_empty()) else {
        return problem("the agent gave no final answer");
    };
    let Ok(value) = json::parse(answer) else {
        return problem("the agent's final answer is not JSON");
    };
    let error = match from_json_schema(schema)?.safe_parse(&value) {
        Ok(value) => return Ok(StepAnswer::Value(value)),
        Err(error) => error,
    };
    let issues = error.issues.iter().take(5).map(|issue| {
        let path: Vec<String> = issue.path.iter().map(ToString::to_string).collect();
        let at = if path.is_empty() {
            "(root)".to_owned()
        } else {
            path.join(".")
        };
        format!("{at}: {}", issue.message)
    });
    let issues: Vec<String> = issues.collect();
    Ok(StepAnswer::Problem(format!(
        "the agent's final answer does not match the output schema ({})",
        issues.join("; ")
    )))
}

/// What [`check_step_output`] made of an answer.
#[derive(Clone, Debug, PartialEq)]
pub enum StepAnswer {
    /// The answer, parsed. The schema's root is an object, so this is one.
    Value(Value),
    Problem(String),
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Not as the TypeScript does, on purpose (rust/DIFFERENCES.md).
    #[test]
    fn names_that_every_javascript_object_has_are_like_any_other() {
        let of =
            |schema: Value| -> IndexMap<String, Value> { schema.as_object().unwrap().clone().into_iter().collect() };
        let mut named = of(json!({ "type": "object", "properties": { "constructor": { "type": "string" } } }));
        assert_eq!(step_output_schema_problem(&named), None);
        assert_eq!(
            check_step_output(&named, Some("{}")).unwrap(),
            StepAnswer::Value(json!({}))
        );

        named.insert("required".to_owned(), json!(["constructor"]));
        let lacks = "the agent's final answer does not match the output schema \
                     (constructor: Invalid input: expected string, received undefined)";
        assert_eq!(
            check_step_output(&named, Some("{}")).unwrap(),
            StepAnswer::Problem(lacks.to_owned())
        );

        let refers = of(json!({ "type": "object", "properties": { "a": { "$ref": "#/$defs/toString" } } }));
        let missing = "the output schema is not a JSON Schema Orrery can check: Reference not found: #/$defs/toString";
        assert_eq!(step_output_schema_problem(&refers).unwrap(), missing);
    }
}
