//! Configuration files against what the TypeScript makes of them (rust/vectors/core/config.rec.mjs).

use orrery_js::json;
use orrery_model::OrreryConfig;
use orrery_schema::{Parse as _, Segment};
use orrery_vectors::Answer;
use serde_json::{Value, json};

use crate::edits::Documents;

#[test]
fn reads_or_refuses_a_configuration_as_typescript_does() {
    let mut documents = Documents::default();
    // By value: a configuration's keys come in the order of its type here, and in the order of the file
    // where its schema keeps what it does not know.
    orrery_vectors::load("core/config.parse").check_values(|case| {
        let document = documents.document(&case.input());
        let error = match OrreryConfig::parse(&document) {
            Ok(config) => return Answer::json(&json::to_value(&config)),
            Err(error) => error,
        };
        let issues = error.issues.iter().map(|issue| {
            let path = issue.path.iter().map(|segment| match segment {
                Segment::Key(key) => json!(key),
                Segment::Index(index) => json!(index),
            });
            json!({ "path": path.collect::<Vec<Value>>(), "message": issue.message })
        });
        Answer::json(&json!({ "issues": issues.collect::<Vec<Value>>() }))
    });
}
