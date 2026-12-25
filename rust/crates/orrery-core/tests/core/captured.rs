//! The arguments and answers of calls captured from the TypeScript tests (rust/tools/capture.mjs).

use orrery_base::{Json, OrreryError, json};
use orrery_vectors::{Answer, Case};
use serde::{Deserialize, Serialize};

pub fn refusal_json(error: &OrreryError) -> Json {
    json!({ "code": error.code().as_str(), "message": error.message(), "details": error.details() })
}

pub fn error(error: &OrreryError) -> Answer {
    let details = error.details().map(|d| Json::Object(d.clone()).to_string());
    Answer::error(Some(error.code().as_str()), error.message(), details.as_deref())
}

pub fn optional<T: Serialize>(value: Option<T>) -> Answer {
    value.map_or_else(Answer::undefined, |value| Answer::json(&value))
}

/// The `n`th argument of a captured call. An `undefined` one reads as absent.
pub fn arg<T: for<'de> Deserialize<'de>>(case: &Case, n: usize) -> Option<T> {
    let args: Vec<Json> = case.input();
    let value = args.get(n)?;
    if value.get("$") == Some(&json!("undefined")) {
        return None;
    }
    Some(serde_json::from_value(value.clone()).unwrap_or_else(|e| panic!("{}: argument {n}: {e}", case.name)))
}

pub fn need<T: for<'de> Deserialize<'de>>(case: &Case, n: usize) -> T {
    arg(case, n).unwrap_or_else(|| panic!("{}: no argument {n}", case.name))
}
