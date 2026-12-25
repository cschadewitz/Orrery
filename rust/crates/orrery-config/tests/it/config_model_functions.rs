//! The functions under the configuration model that touch no file, on the cases of
//! rust/vectors/config/config-edits.rec.mjs.

use orrery_base::{Json, Result, json};
use orrery_config::config_capabilities::effective_capabilities;
use orrery_config::config_collection_edits::lower_config_edits;
use orrery_config::config_form_visibility::config_field_visibility;
use orrery_config::config_model::split_path;
use orrery_config::config_references::config_reference_errors;
use orrery_js::json::{parse, stringify, to_value};
use orrery_model::OrreryConfig;
use orrery_protocol::ConfigEditIntent;
use orrery_schema::Parse;
use orrery_vectors::{Answer, load};
use orrery_yaml::Key;
use serde::{Deserialize, Serialize};

use crate::workspace::failure;

fn answer<T: Serialize>(result: Result<T>) -> Answer {
    match result {
        Ok(value) => Answer::Output(stringify(&value)),
        Err(error) => {
            let told = failure(&error);
            let details = told.get("details").map(stringify);
            Answer::error(told["code"].as_str(), error.message(), details.as_deref())
        }
    }
}

/// The case's value, or `None` for `undefined`.
fn value(input: &str) -> Option<Json> {
    let value: Json = parse(input).expect("a value");
    (value != json!({ "$": "undefined" })).then_some(value)
}

#[test]
fn structured_edits_leave_the_text_that_the_typescript_leaves() {
    #[derive(Deserialize)]
    struct Edits {
        text: String,
        edits: Vec<ConfigEditIntent>,
    }
    load("config/config-edits.lower").check(|case| {
        let Edits { text, edits } = case.input();
        answer(lower_config_edits(&text, &edits))
    });
}

#[test]
fn a_fields_path_is_split_at_the_same_places() {
    load("config/config-edits.paths").check(|case| {
        let key = |key: Key| match key {
            Key::String(key) => json!(key),
            // As the vectors write a number that JSON does not hold.
            Key::Number(key) if key.is_infinite() => json!({ "$": "number", "v": "Infinity" }),
            Key::Number(key) => json!(key),
        };
        answer(split_path(&case.input::<String>()).map(|path| path.into_iter().map(key).collect::<Vec<Json>>()))
    });
}

#[test]
fn references_that_lead_nowhere_are_told_in_the_same_order() {
    load("config/config-edits.references").check(|case| {
        let config = OrreryConfig::parse(&case.input()).expect("a configuration");
        answer(Ok(config_reference_errors(&config)))
    });
}

#[test]
fn agents_have_the_capabilities_that_the_typescript_finds() {
    load("config/config-edits.capabilities").check(|case| match effective_capabilities(value(&case.input).as_ref()) {
        Ok(None) => Answer::undefined(),
        found => answer(found.map(|found| to_value(&found))),
    });
}

#[test]
fn fields_are_classified_as_the_typescript_classifies_them() {
    load("config/config-edits.visibility").check(|case| {
        let paths: Vec<String> = case.input();
        answer(Ok(paths
            .iter()
            .map(|path| config_field_visibility(path))
            .collect::<Vec<_>>()))
    });
}
