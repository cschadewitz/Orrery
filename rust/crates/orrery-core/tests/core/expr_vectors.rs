//! Expressions against what the TypeScript answers (rust/vectors/core/expr.rec.mjs).

use orrery_base::OrreryError;
use orrery_core::expr::{EvalOptions, JsValue, check_expression, evaluate_expression};
use orrery_core::util::path_get::path_get;
use orrery_vectors::Answer;
use serde_json::{Value, json};

/// A value as rust/tools/vectors/codec.mjs writes it.
fn encode(value: &JsValue) -> Value {
    match value {
        JsValue::Undefined => json!({ "$": "undefined" }),
        JsValue::Null => Value::Null,
        JsValue::Bool(b) => json!(b),
        JsValue::Number(n) if n.is_finite() && !(*n == 0.0 && n.is_sign_negative()) => orrery_js::json::number(*n),
        JsValue::Number(n) if *n == 0.0 => json!({ "$": "number", "v": "-0" }),
        JsValue::Number(n) => json!({ "$": "number", "v": orrery_js::number::to_string(*n) }),
        JsValue::String(s) => json!(&**s),
        JsValue::Array(items) => items.iter().map(encode).collect(),
        JsValue::Object(fields) => fields
            .iter()
            .filter(|(_, value)| !matches!(value, JsValue::Undefined))
            .map(|(key, value)| (key.to_string(), encode(value)))
            .collect(),
        JsValue::Method(name) => json!({ "$": "method", "v": name }),
        JsValue::Host(_) => json!({ "$": "host" }),
    }
}

fn context() -> JsValue {
    let context: Value = orrery_vectors::load("core/expr.context").cases()[0].answer.output();
    JsValue::from(&context)
}

fn evaluate(source: &str, context: &JsValue) -> Answer {
    match evaluate_expression(source, context, &EvalOptions::default()) {
        Ok(value) => Answer::Output(orrery_js::json::stringify(&encode(&value))),
        Err(error) => refusal(&error),
    }
}

/// An error as the recorder writes it: only an Orrery error has a code and details.
pub fn refusal(error: &OrreryError) -> Answer {
    let details = error
        .details()
        .map(|details| orrery_js::json::stringify(&Value::Object(details.clone())));
    Answer::error(
        error.is_orrery().then(|| error.code().as_str()),
        error.message(),
        details.as_deref(),
    )
}

fn check(source: &str) -> Answer {
    match check_expression(source) {
        Some(message) => Answer::json(&message),
        None => Answer::undefined(),
    }
}

#[test]
fn evaluates_as_typescript_does() {
    let context = context();
    orrery_vectors::load("core/expr.evaluate").check(|case| evaluate(&case.input::<String>(), &context));
}

#[test]
fn walks_a_path_as_typescript_does() {
    let context: Value = orrery_vectors::load("core/expr.context").cases()[0].answer.output();
    orrery_vectors::load("core/expr.path").check(|case| {
        path_get(&context, &case.input::<String>()).map_or_else(Answer::undefined, |found| {
            Answer::Output(orrery_js::json::stringify(&*found))
        })
    });
}

#[test]
fn refuses_what_typescript_refuses_in_its_words() {
    orrery_vectors::load("core/expr.check").check(|case| check(&case.input::<String>()));
}
