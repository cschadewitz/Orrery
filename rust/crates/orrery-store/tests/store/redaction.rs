//! What redaction hides, against what TypeScript answered (`rust/vectors/store`).

use orrery_base::Json;
use orrery_js::json as js;
use orrery_store::{protected_needles, public_input_vars, redact_execution_value};
use orrery_vectors::Answer;
use serde::Deserialize;

#[derive(Deserialize)]
struct Redaction {
    value: Json,
    secrets: Vec<Json>,
    keys: bool,
}

#[test]
fn hides_every_known_literal() {
    orrery_vectors::load("store/execution-store.redact").check(|case| {
        let input: Redaction = case.input();
        Answer::Output(js::stringify(&redact_execution_value(
            &input.value,
            &input.secrets,
            input.keys,
        )))
    });
}

#[test]
fn looks_for_the_longest_first() {
    orrery_vectors::load("store/execution-store.needles")
        .check(|case| Answer::json(&protected_needles(&case.input::<Vec<Json>>())));
}

#[test]
fn shows_a_runs_variables_without_the_sensitive_ones() {
    orrery_vectors::load("store/execution-store.public-vars")
        .check(|case| Answer::Output(js::stringify(&public_input_vars(&case.input()))));
}
