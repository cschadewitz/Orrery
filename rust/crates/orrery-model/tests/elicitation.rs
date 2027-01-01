//! packages/core/test/elicitation-1133.test.ts, and what the TypeScript answers for some 900 forms
//! and answers more.

#![allow(clippy::unwrap_used)]

use orrery_js::json;
use orrery_model::elicitation::{
    ElicitationAnswer, elicitation_form, elicitation_of, encode_elicitation_answer, parse_elicitation_answer,
};
use orrery_model::{ELICITATION_DECLINE, ElicitationForm};
use orrery_vectors::Answer;
use serde_json::{Value, json};

fn form(schema: Value) -> ElicitationForm {
    elicitation_form("Question?", Some(&schema)).unwrap()
}

fn refused(schema: Value) -> String {
    elicitation_form("Q", Some(&schema)).unwrap_err()
}

fn field(field: Value) -> Value {
    json!({ "properties": { "k": field } })
}

fn accept(content: Value) -> String {
    json!({ "action": "accept", "content": content }).to_string()
}

fn every() -> ElicitationForm {
    form(json!({
        "type": "object",
        "properties": {
            "pick": { "type": "string", "oneOf": [{ "const": "a", "title": "A" }, { "const": "b" }] },
            "named": { "type": "string", "enum": ["x", "y"], "enumNames": ["Ex", "Why"] },
            "many": { "type": "array", "items": { "anyOf": [{ "const": "p" }, { "const": "q" }, { "const": "r" }] }, "maxItems": 2 },
            "words": { "type": "string", "maxLength": 5, "format": "email" },
            "count": { "type": "integer", "minimum": 1, "maximum": 3 },
            "ratio": { "type": "number" },
            "ok": { "type": "boolean", "default": true },
        },
        "required": ["pick", "many"],
    }))
}

#[test]
fn keeps_every_field_kind_in_order_with_its_bounds() {
    assert_eq!(
        json::to_value(&every().fields),
        json!([
            { "key": "pick", "required": true, "kind": "choice", "options": [{ "value": "a", "label": "A" }, { "value": "b", "label": "b" }] },
            { "key": "named", "required": false, "kind": "choice", "options": [{ "value": "x", "label": "Ex" }, { "value": "y", "label": "Why" }] },
            { "key": "many", "required": true, "kind": "multi", "maxItems": 2,
              "options": [{ "value": "p", "label": "p" }, { "value": "q", "label": "q" }, { "value": "r", "label": "r" }] },
            { "key": "words", "required": false, "kind": "text", "maxLength": 5, "format": "email" },
            { "key": "count", "required": false, "kind": "number", "integer": true, "minimum": 1, "maximum": 3 },
            { "key": "ratio", "required": false, "kind": "number", "integer": false },
            { "key": "ok", "required": false, "kind": "boolean", "default": true },
        ])
    );
}

#[test]
fn declines_what_it_cannot_show_or_would_not_enforce() {
    assert!(elicitation_form("Q", None).unwrap_err().contains("no schema"));
    for (schema, reason) in [
        (json!({ "type": "object", "properties": {} }), "no fields"),
        (
            field(json!({ "type": "string", "_meta": { "codex": { "isSecret": true } } })),
            "secret",
        ),
        (field(json!({ "type": "string", "writeOnly": true })), "secret"),
        (field(json!({ "type": "object" })), "cannot show"),
        (
            field(json!({ "type": "array", "items": { "type": "string" } })),
            "without options",
        ),
        (
            field(json!({ "type": "string", "oneOf": [{ "const": 1 }] })),
            "cannot read",
        ),
        (json!({ "type": "string" }), "not an object"),
        (field(json!({ "type": "string", "pattern": "^a+$" })), "'pattern'"),
        (
            field(json!({ "type": "number", "exclusiveMinimum": 0 })),
            "'exclusiveMinimum'",
        ),
        (field(json!({ "type": "integer", "multipleOf": 2 })), "'multipleOf'"),
        (field(json!({ "type": "string", "format": "ipv4" })), "format"),
        (field(json!({ "type": "string", "maxLength": -1 })), "'maxLength'"),
        (
            field(json!({ "type": "string", "enum": ["a"], "pattern": "a" })),
            "'pattern'",
        ),
        (
            field(json!({ "type": "array", "items": { "enum": ["a"], "maxLength": 1 } })),
            "items",
        ),
        (
            field(json!({ "type": "array", "items": { "type": "number", "enum": ["a"] } })),
            "not text",
        ),
        (
            field(json!({ "type": "string", "oneOf": [{ "const": "a", "pattern": "a" }] })),
            "cannot read",
        ),
        (field(json!({ "type": "boolean", "const": true })), "'const'"),
    ] {
        let refused = refused(schema.clone());
        assert!(refused.contains(reason), "{schema}: {refused}");
    }
}

#[test]
fn declines_an_ambiguous_choice_and_a_repeated_value() {
    for ambiguous in [
        json!({ "type": "string", "oneOf": [{ "const": "a" }], "enum": ["b"] }),
        json!({ "type": "string", "oneOf": [{ "const": "a" }], "anyOf": [{ "const": "b" }] }),
        json!({ "type": "array", "items": { "anyOf": [{ "const": "a" }], "enum": ["b"] } }),
        json!({ "type": "string", "oneOf": [{ "const": "a" }], "enumNames": ["A"] }),
        json!({ "type": "string", "oneOf": { "const": "a" } }),
        json!({ "type": "string", "oneOf": [{ "const": "a" }, { "const": "a", "title": "A again" }] }),
        json!({ "type": "string", "enum": ["a", "a"] }),
        json!({ "type": "array", "items": { "anyOf": [{ "const": "a" }, { "const": "a" }] } }),
    ] {
        refused(field(ambiguous));
    }
}

#[test]
fn declines_a_field_with_a_name_objects_already_answer_to() {
    for key in ["__proto__", "constructor", "toString", "hasOwnProperty"] {
        assert!(refused(json!({ "properties": { key: { "type": "string" } } })).contains("reserves"));
        let read =
            json!({ "elicitation": { "message": "Q", "fields": [{ "key": key, "kind": "text", "required": false }] } });
        assert_eq!(elicitation_of(read.as_object()), None);
    }
}

#[test]
fn declines_a_required_list_it_cannot_take_as_it_is() {
    for required in [
        Value::Null,
        json!(["k", "missing"]),
        json!(["k", 1]),
        json!(["k", "k"]),
        json!("k"),
    ] {
        let schema = json!({ "properties": { "k": { "type": "string" } }, "required": required });
        assert!(refused(schema).contains("required"));
    }
}

#[test]
fn declines_a_form_that_allows_more_or_goes_past_its_limits() {
    let k = json!({ "k": { "type": "string" } });
    refused(json!({ "properties": k, "additionalProperties": true }));
    refused(json!({ "properties": k, "minProperties": 1 }));
    form(json!({ "$schema": "x", "properties": k, "additionalProperties": false }));
    let many: serde_json::Map<_, _> = (0..21)
        .map(|i| (format!("f{i}"), json!({ "type": "string" })))
        .collect();
    refused(json!({ "properties": many }));

    // Of a list that is over its cap no item is looked at.
    let long = "x".repeat(2_001);
    let name = |i: usize| if i == 0 { long.clone() } else { format!("f{i}") };
    let options = |count: usize| {
        let options: Vec<_> = (0..count).map(|i| json!({ "const": name(i) })).collect();
        refused(field(json!({ "type": "string", "oneOf": options })))
    };
    let fields = |count: usize| {
        let fields = (0..count).map(|i| (name(i), json!({ "type": "string" })));
        refused(json!({ "properties": fields.collect::<serde_json::Map<_, _>>() }))
    };
    for (said, wanted) in [
        (options(51), "array to have <=50 items"),
        (options(50), "string to have <=2000 characters"),
        (options(0), "array to have >=1 items"),
        (fields(21), "array to have <=20 items"),
        (fields(20), "string to have <=200 characters"),
    ] {
        assert!(said.contains(wanted), "{said}");
    }
}

#[test]
fn is_read_back_from_an_inputs_context_when_well_formed() {
    let context = json!({ "elicitation": every() });
    assert_eq!(elicitation_of(context.as_object()), Some(every()));
    assert_eq!(
        elicitation_of(json!({ "elicitation": { "message": "x", "fields": [] } }).as_object()),
        None
    );
    assert_eq!(elicitation_of(json!({ "toolCall": {} }).as_object()), None);
    assert_eq!(elicitation_of(None), None);
}

#[test]
fn accepts_an_answer_that_fits_leaving_empty_text_out() {
    let answer = accept(json!({ "pick": "a", "many": ["p", "r"], "words": "", "count": 2, "ok": false }));
    let parsed = parse_elicitation_answer(&every(), &answer).unwrap();
    let kept = json!({ "action": "accept", "content": { "pick": "a", "many": ["p", "r"], "count": 2, "ok": false } });
    assert_eq!(json::to_value(&parsed), kept);
    assert_eq!(
        parse_elicitation_answer(&every(), ELICITATION_DECLINE).unwrap(),
        ElicitationAnswer::Decline
    );
    assert_eq!(
        encode_elicitation_answer(&ElicitationAnswer::Decline),
        ELICITATION_DECLINE
    );
    let encoded = encode_elicitation_answer(&parsed);
    assert_eq!(parse_elicitation_answer(&every(), &encoded).unwrap(), parsed);
}

#[test]
fn checks_the_format_of_a_text() {
    for (format, good, bad) in [
        ("email", "a@b.example", "not an email"),
        ("uri", "https://example.invalid/x", "example.invalid"),
        ("date", "2026-02-28", "2026-02-30"),
        ("date-time", "2026-11-27T18:00:00Z", "2026-11-27 18:00"),
    ] {
        let form = form(json!({ "properties": { "v": { "type": "string", "format": format } } }));
        parse_elicitation_answer(&form, &accept(json!({ "v": good }))).unwrap();
        let error = parse_elicitation_answer(&form, &accept(json!({ "v": bad }))).unwrap_err();
        assert!(error.message().contains("not a valid"), "{error}");
    }
}

#[test]
fn refuses_an_answer_that_does_not_fit() {
    let refuses = |answer: &str| {
        let error = parse_elicitation_answer(&every(), answer).unwrap_err();
        assert!(
            error.is(orrery_base::ErrorCode::RunState) && error.message().contains("does not fit the question"),
            "{error}"
        );
    };
    for answer in [
        "Postgres",
        r#"{"action":"cancel"}"#,
        r#"{"action":"decline","content":{}}"#,
        r#"{"action":"accept","content":{"pick":"a","many":["p"]},"x":1}"#,
    ] {
        refuses(answer);
    }
    for content in [
        json!({ "pick": "a", "many": ["p"], "other": "x" }),
        json!({ "many": ["p"] }),
        json!({ "pick": "c", "many": ["p"] }),
        json!({ "pick": "a", "many": ["p", "p"] }),
        json!({ "pick": "a", "many": ["p", "q", "r"] }),
        json!({ "pick": "a", "many": [] }),
        json!({ "pick": "a", "many": ["p"], "words": "toolong" }),
        json!({ "pick": "a", "many": ["p"], "count": 1.5 }),
        json!({ "pick": "a", "many": ["p"], "count": 9 }),
        json!({ "pick": "a", "many": ["p"], "ok": "yes" }),
    ] {
        refuses(&accept(content));
    }
}

/// The form the recorder answers with, from its own vector.
fn recorded_form(context: &str) -> ElicitationForm {
    let context = json::parse(context).unwrap();
    elicitation_of(context.as_object()).unwrap()
}

#[test]
fn answers_as_the_typescript_does() {
    orrery_vectors::load("core/elicitation.form").check(|case| {
        let input = json::parse(&case.input).unwrap();
        let message = input.get("message").and_then(Value::as_str).unwrap_or("Q");
        Answer::Output(match elicitation_form(message, input.get("schema")) {
            Ok(form) => json::stringify(&json!({ "form": form })),
            Err(refused) => json::stringify(&json!({ "refused": refused })),
        })
    });
    orrery_vectors::load("core/elicitation.of").check(|case| {
        let context = json::parse(&case.input).unwrap();
        Answer::Output(json::stringify(&elicitation_of(context.as_object())))
    });
    let of = orrery_vectors::load("core/elicitation.of");
    let every = recorded_form(&of.cases()[0].input);
    let formats: serde_json::Map<_, _> = ["email", "uri", "date", "date-time"]
        .map(|format| (format.to_owned(), json!({ "type": "string", "format": format })))
        .into_iter()
        .collect();
    let formats = form(json!({ "properties": formats }));
    orrery_vectors::load("core/elicitation.answer").check(|case| {
        let input = json::parse(&case.input).unwrap();
        let form = if input["form"] == "formats" { &formats } else { &every };
        match parse_elicitation_answer(form, input["answer"].as_str().unwrap()) {
            Ok(parsed) => {
                let encoded = encode_elicitation_answer(&parsed);
                Answer::Output(json::stringify(&json::to_value(
                    &json!({ "parsed": parsed, "encoded": encoded }),
                )))
            }
            Err(error) => {
                let details = json::stringify(&error.details());
                Answer::error(Some("RUN_STATE"), error.message(), Some(&details))
            }
        }
    });
}
