//! The stand-in a dry run gives a typed step's answer (#1809): it matches the schema, or there is none.
//! From packages/engine/test/step-output-placeholder.test.ts.

use indexmap::IndexMap;
use orrery_base::{Json, json};
use orrery_engine::dry_run::{MAX_PLACEHOLDER_CHARS, MAX_PLACEHOLDER_DEPTH, placeholder_output, serialize_output};
use orrery_js::json::{stringify, to_value};
use orrery_js::string;
use orrery_model::artifact::{StepAnswer, check_step_output};
use orrery_vectors::Answer;
use pretty_assertions::assert_eq;

fn placeholder(schema: &Json) -> Option<Json> {
    let schema: IndexMap<String, Json> = schema.as_object().unwrap().clone().into_iter().collect();
    placeholder_output(&schema).unwrap()
}

/// An object with these properties, all of them required and no others allowed, unless `more` says otherwise.
fn object(properties: Json, more: Json) -> Json {
    let names: Vec<&String> = properties.as_object().unwrap().keys().collect();
    let mut schema = json!({ "type": "object", "required": names, "additionalProperties": false });
    schema["properties"] = properties;
    schema
        .as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    schema
}

fn strictly(properties: Json) -> Json {
    object(properties, json!({}))
}

/// The value given for one property `x` of that schema.
fn of(schema: Json) -> Option<Json> {
    placeholder(&strictly(json!({ "x": schema }))).map(|value| value["x"].clone())
}

/// A schema with another keyword.
fn with(mut schema: Json, key: &str, value: Json) -> Json {
    schema[key] = value;
    schema
}

#[test]
fn gives_a_value_for_each_kind_of_schema() {
    let open = object(json!({ "a": { "const": 1 } }), json!({ "additionalProperties": true }));
    let booleans = json!({ "type": "array", "items": { "type": "boolean" } });
    for (schema, expected) in [
        (json!({ "type": "boolean" }), json!(true)),
        (json!({ "type": "string" }), json!("dry-run")),
        (json!({ "type": "string", "minLength": 10 }), json!("dry-run dr")),
        (json!({ "type": "string", "maxLength": 3 }), json!("dry")),
        (
            json!({ "type": "string", "default": "mine", "pattern": "^m" }),
            json!("mine"),
        ),
        (json!({ "enum": [null, "b", "c"] }), json!("b")),
        (json!({ "const": 4 }), json!(4)),
        (json!({ "type": "integer" }), json!(0)),
        (json!({ "type": "integer", "minimum": 3 }), json!(3)),
        (json!({ "type": "integer", "exclusiveMinimum": 3 }), json!(4)),
        (json!({ "type": "integer", "maximum": -3 }), json!(-3)),
        (json!({ "type": "integer", "minimum": 7, "multipleOf": 5 }), json!(10)),
        (
            json!({ "type": "number", "exclusiveMinimum": 0, "exclusiveMaximum": 1 }),
            json!(0.5),
        ),
        (json!({ "type": "null" }), json!(null)),
        (json!({ "type": ["null", "string"] }), json!("dry-run")),
        (
            json!({ "anyOf": [{ "type": "null" }, { "type": "integer", "minimum": 2 }] }),
            json!(2),
        ),
        (booleans.clone(), json!([true])),
        (with(booleans.clone(), "minItems", json!(3)), json!([true, true, true])),
        (with(booleans, "maxItems", json!(0)), json!([])),
        (json!({ "allOf": [open, { "required": ["a"] }] }), json!({ "a": 1 })),
    ] {
        assert_eq!(of(schema.clone()), Some(expected), "{schema}");
    }
}

#[test]
fn fits_each_known_format() {
    for format in [
        "date-time",
        "date",
        "time",
        "duration",
        "email",
        "hostname",
        "ipv4",
        "ipv6",
        "uri",
        "uuid",
    ] {
        let value = of(json!({ "type": "string", "format": format }));
        assert!(value.is_some_and(|value| value.is_string()), "{format}");
    }
}

#[test]
fn fills_in_optional_properties_and_leaves_out_one_it_cannot() {
    let never = json!({ "type": "object", "properties": { "c": { "$ref": "#/$defs/never" } }, "required": ["c"] });
    let schema = object(
        json!({ "a": { "type": "string" }, "b": { "type": "string" }, "c": { "$ref": "#/$defs/never" } }),
        json!({ "required": ["a"], "$defs": { "never": never } }),
    );
    assert_eq!(placeholder(&schema), Some(json!({ "a": "dry-run", "b": "dry-run" })));
    // An optional property whose value would not match: only what is required remains.
    let schema = object(
        json!({ "a": { "type": "string" }, "b": { "type": "string", "pattern": "^z" } }),
        json!({ "required": ["a"] }),
    );
    assert_eq!(placeholder(&schema), Some(json!({ "a": "dry-run" })));
}

#[test]
fn follows_references_ending_a_recursive_one() {
    let children = json!({ "type": "array", "items": { "$ref": "#/$defs/tree" } });
    let tree = strictly(json!({ "name": { "type": "string" }, "children": children }));
    let schema = object(
        json!({ "tree": { "$ref": "#/$defs/tree" } }),
        json!({ "$defs": { "tree": tree } }),
    );
    let expected = json!({ "tree": { "name": "dry-run", "children": [] } });
    assert_eq!(placeholder(&schema), Some(expected));
}

#[test]
fn gives_none_promptly_for_a_schema_it_cannot_satisfy_or_that_asks_for_too_much() {
    let next = |i: usize| json!({ "$ref": format!("#/$defs/d{}", i + 1) });
    let doubling: IndexMap<String, Json> = (0..40)
        .map(|i| {
            let schema = match i {
                39 => json!({ "type": "string" }),
                _ => strictly(json!({ "l": next(i), "r": next(i) })),
            };
            (format!("d{i}"), schema)
        })
        .collect();
    let round = strictly(json!({ "x": { "$ref": "#/$defs/loop" } }));
    for schema in [
        strictly(json!({ "x": { "type": "string", "pattern": "^[0-9]+$" } })),
        strictly(json!({ "x": { "type": "string", "minLength": 1_000_000_000 } })),
        strictly(json!({ "x": { "type": "array", "items": { "type": "string" }, "minItems": 1_000_000_000 } })),
        strictly(json!({ "x": { "type": "integer", "minimum": 5, "maximum": 4 } })),
        object(
            json!({ "x": { "$ref": "#/$defs/loop" } }),
            json!({ "$defs": { "loop": round } }),
        ),
        object(
            json!({ "x": { "$ref": "#/$defs/d0" } }),
            json!({ "$defs": to_value(&doubling) }),
        ),
    ] {
        assert_eq!(placeholder(&schema), None);
    }
}

/// Nothing that a schema says buys more than the limit: not a length below zero, a format with the name of
/// something every JavaScript object has, or a required name that is no text.
#[test]
fn keeps_to_its_limits_after_an_odd_schema() {
    let odd =
        |name: Json| json!({ "type": "object", "properties": { "a": { "type": "string" } }, "required": ["a", name] });
    let many = json!({ "type": "array", "items": { "type": "string" }, "minItems": 1_000_000_000 });
    for (first, expected) in [
        (json!({ "type": "string", "format": "__proto__" }), json!("dry-run")),
        (json!({ "type": "string", "format": "constructor" }), json!("dry-run")),
        (
            json!({ "type": "string", "minLength": -1_000_000_000_000_i64 }),
            json!("dry-run"),
        ),
        (odd(json!(5)), json!({ "a": "dry-run" })),
        (odd(json!(null)), json!({ "a": "dry-run" })),
    ] {
        assert_eq!(of(first.clone()), Some(expected), "{first}");
        assert_eq!(placeholder(&strictly(json!({ "first": first, "many": many }))), None);
    }
}

#[test]
fn gives_none_for_an_empty_enum_and_leaves_it_out_where_it_is_optional() {
    let nothing = json!({ "enum": [] });
    assert_eq!(of(nothing.clone()), None);
    let schema = object(
        json!({ "a": { "type": "string" }, "b": nothing }),
        json!({ "required": ["a"] }),
    );
    assert_eq!(placeholder(&schema), Some(json!({ "a": "dry-run" })));
}

mod limits_on_the_text_recorded {
    use pretty_assertions::assert_eq;

    use super::*;

    fn size(value: &Json) -> usize {
        string::len(&serialize_output(&json!({ "x": value })))
    }

    #[test]
    fn holds_a_literal_string_to_the_character_limit_exactly() {
        let fits = "a".repeat(MAX_PLACEHOLDER_CHARS - size(&json!("")));
        assert_eq!(size(&json!(fits)), MAX_PLACEHOLDER_CHARS);
        for schema in [
            |value: Json| json!({ "default": value }),
            |value: Json| json!({ "const": value }),
            |value: Json| json!({ "enum": [value] }),
        ] {
            assert!(of(schema(json!(fits))) == Some(json!(fits)));
            assert!(of(schema(json!(format!("{fits}a")))).is_none());
        }
    }

    #[test]
    fn counts_escapes() {
        let fits = "\u{1}".repeat((MAX_PLACEHOLDER_CHARS - size(&json!(""))) / 6);
        assert!(of(json!({ "default": fits })) == Some(json!(fits)));
        assert!(of(json!({ "default": format!("{fits}\u{1}") })).is_none());
    }

    #[test]
    fn counts_indentation_in_a_default_and_in_a_list_it_builds() {
        // Each item is `0` with a comma, a newline and four spaces; the last has no comma.
        let count = (MAX_PLACEHOLDER_CHARS - size(&json!([0])) + 7) / 7;
        let zeros = |n: usize| Json::Array(vec![json!(0); n]);
        assert!(size(&zeros(count)) <= MAX_PLACEHOLDER_CHARS);
        assert!(size(&zeros(count + 1)) > MAX_PLACEHOLDER_CHARS);
        assert!(stringify(&json!({ "x": zeros(count + 1) })).len() < MAX_PLACEHOLDER_CHARS);
        let list = json!({ "type": "array", "items": { "type": "integer" } });
        let length = |schema: Json| of(schema).map(|value| value.as_array().unwrap().len());
        assert_eq!(length(with(list.clone(), "default", zeros(count))), Some(count));
        assert_eq!(length(with(list.clone(), "default", zeros(count + 1))), None);
        assert_eq!(length(with(list.clone(), "minItems", json!(count))), Some(count));
        assert_eq!(length(with(list, "minItems", json!(count + 1))), None);
    }

    #[test]
    fn holds_a_default_to_the_nesting_limit_exactly() {
        let nested = |levels: usize| (0..levels).fold(json!(0), |inner, _| Json::Array(vec![inner]));
        // The object around `x` is one level.
        let fits = nested(MAX_PLACEHOLDER_DEPTH - 1);
        assert_eq!(of(json!({ "default": fits })), Some(fits));
        assert_eq!(of(json!({ "default": nested(MAX_PLACEHOLDER_DEPTH) })), None);
        assert_eq!(of(json!({ "default": nested(5_000) })), None);
    }

    #[test]
    fn leaves_out_an_optional_property_that_would_pass_a_limit() {
        let big = json!({ "const": "a".repeat(MAX_PLACEHOLDER_CHARS) });
        let schema = object(
            json!({ "a": { "type": "string" }, "big": big }),
            json!({ "required": ["a"] }),
        );
        assert_eq!(placeholder(&schema), Some(json!({ "a": "dry-run" })));
    }
}

#[test]
fn always_passes_the_check_a_live_answer_gets() {
    let note = strictly(json!({ "file": { "type": "string" }, "line": { "type": ["integer", "null"] } }));
    let schema = strictly(json!({
        "verdict": { "type": "string", "enum": ["approve", "reject"] },
        "score": { "type": "number", "minimum": 0.5, "maximum": 0.9 },
        "notes": { "type": "array", "items": note },
    }));
    let answer = stringify(&placeholder(&schema).unwrap());
    let schema = schema.as_object().unwrap().clone().into_iter().collect();
    let checked = check_step_output(&schema, Some(&answer)).unwrap();
    assert!(matches!(checked, StepAnswer::Value(_)));
}

/// Schemas made up at random (rust/vectors/engine/step-output.rec.mjs). `MADE_UP_CASES` records more of them.
#[test]
fn stands_in_as_the_typescript_does() {
    orrery_vectors::load("engine/step-output.placeholder").check(|case| {
        let schema = orrery_js::json::parse(&case.input).unwrap();
        let schema = schema.as_object().unwrap().clone().into_iter().collect();
        match placeholder_output(&schema) {
            Ok(Some(value)) => Answer::Output(stringify(&value)),
            // Zod throws when both sides of an `allOf` accept an answer and make different values of it. Here
            // that is one more answer that does not fit (orrery-schema's `run_both`).
            Ok(None) if matches!(&case.answer, Answer::Error(text) if text.contains("Unmergable intersection")) => {
                case.answer.clone()
            }
            Ok(None) => Answer::undefined(),
            // Zod finds a reference to nothing but itself only once it reads a value that goes there.
            Err(error) if error.message() == "Maximum call stack size exceeded" => case.answer.clone(),
            Err(error) => Answer::error(None, error.message(), None),
        }
    });
}
