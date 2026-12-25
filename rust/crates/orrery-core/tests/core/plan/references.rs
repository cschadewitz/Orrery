use orrery_js::json;
use orrery_model::planning::{ParsedDependencyRef, format_dependency_ref, parse_dependency_ref};
use orrery_model::{DECOMPOSITION_SCHEMA, DEPENDENCY_REF_SCHEMA, WorkItem};
use orrery_schema::{Parse as _, Segment};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::item;

/// What `parse_dependency_ref` answers, or its message.
fn parse(reference: Value) -> Result<ParsedDependencyRef, String> {
    let reference = json::from_value(reference).expect("a reference");
    parse_dependency_ref(&reference).map_err(|error| error.message().to_owned())
}

fn parsed(reference: Value) -> Value {
    let parsed = parse(reference).expect("a dependency reference");
    let mut value = json!({
        "targetKind": parsed.target_kind.as_str(),
        "key": parsed.key,
        "type": parsed.r#type,
        "requiredBy": parsed.required_by,
    });
    for (field, text) in [("stage", parsed.stage), ("rationale", parsed.rationale)] {
        if let Some(text) = text {
            value[field] = json!(text);
        }
    }
    value
}

#[test]
fn keeps_legacy_work_items_readable_when_their_raw_references_were_previously_accepted() {
    let raw = json::to_value(&item("legacy", json!({ "dependsOn": ["@spec"] })));
    let read = WorkItem::parse(&raw).expect("a work item");
    assert_eq!(json::to_value(&read.depends_on), json!(["@spec"]));
}

#[test]
fn rejects_malformed_references_with_a_decomposition_path() {
    for reference in [
        json!("@spec"),
        json!("decision:"),
        json!("a@b@c"),
        json!({ "on": "soft:x", "type": "blocks" }),
    ] {
        assert!(DEPENDENCY_REF_SCHEMA.safe_parse(&reference).is_err(), "{reference}");
        let decomposition = json!({ "items": [{ "slug": "api", "title": "API", "dependsOn": [reference] }] });
        let error = DECOMPOSITION_SCHEMA.safe_parse(&decomposition).expect_err("a refusal");
        let expected: Vec<Segment> = vec!["items".into(), 0.into(), "dependsOn".into(), 0.into()];
        assert_eq!(error.issues[0].path, expected);
    }
}

#[test]
fn parses_the_string_grammar() {
    assert_eq!(
        parsed(json!("auth-api")),
        json!({ "targetKind": "work-item", "key": "auth-api", "type": "blocks", "requiredBy": "start" })
    );
    assert_eq!(
        parsed(json!("auth-api@spec")),
        json!({
            "targetKind": "work-item", "key": "auth-api", "stage": "spec", "type": "blocks", "requiredBy": "start"
        })
    );
    assert_eq!(parsed(json!("soft:auth-api"))["type"], "soft");
    assert_eq!(
        parsed(json!("informs:auth-api@spec#build")),
        json!({
            "targetKind": "work-item", "key": "auth-api", "stage": "spec", "type": "informs", "requiredBy": "build"
        })
    );
    assert_eq!(
        parsed(json!("decision:storage")),
        json!({ "targetKind": "decision", "key": "storage", "type": "blocks", "requiredBy": "start" })
    );
    assert_eq!(
        parsed(json!("external:vendor-contract#deploy")),
        json!({ "targetKind": "external", "key": "vendor-contract", "type": "blocks", "requiredBy": "deploy" })
    );
    let object = json!({ "on": "auth-api", "type": "soft", "stage": "spec", "requiredBy": "build", "rationale": "r" });
    assert_eq!(
        parsed(object),
        json!({
            "targetKind": "work-item",
            "key": "auth-api",
            "stage": "spec",
            "type": "soft",
            "requiredBy": "build",
            "rationale": "r",
        })
    );
}

#[test]
fn object_form_honours_the_prefixes_and_suffixes_written_in_on() {
    assert_eq!(
        parsed(json!({ "on": "soft:auth-api@spec#build" })),
        parsed(json!("soft:auth-api@spec#build"))
    );
    assert_eq!(
        parsed(json!({ "on": "decision:storage" })),
        json!({ "targetKind": "decision", "key": "storage", "type": "blocks", "requiredBy": "start" })
    );
    // Object fields fill in what `on` leaves out, and may restate it.
    let filled = parsed(json!({ "on": "auth-api@spec", "requiredBy": "build" }));
    assert_eq!(
        (&filled["stage"], &filled["requiredBy"], &filled["type"]),
        (&json!("spec"), &json!("build"), &json!("blocks"))
    );
    assert_eq!(parsed(json!({ "on": "soft:auth-api", "type": "soft" }))["type"], "soft");
}

#[test]
fn rejects_an_object_whose_fields_disagree_with_on() {
    for (reference, conflict) in [
        (
            json!({ "on": "soft:auth-api", "type": "blocks" }),
            "type 'soft' conflicts with type 'blocks'",
        ),
        (
            json!({ "on": "auth-api@spec", "stage": "build" }),
            "stage 'spec' conflicts with stage 'build'",
        ),
        (
            json!({ "on": "auth-api#build", "requiredBy": "deploy" }),
            "requiredBy 'build' conflicts with requiredBy 'deploy'",
        ),
    ] {
        let message = parse(reference).expect_err("a refusal");
        assert!(message.contains(conflict), "{message}");
    }
}

#[test]
fn rejects_references_the_grammar_does_not_cover_in_both_forms() {
    for bad in [
        "@spec",
        "#build",
        "decision:",
        "soft:",
        "external:",
        "foo:bar",
        "auth@",
        "auth#",
        "auth@spec@x",
        "  ",
        "auth@ #build",
    ] {
        for reference in [json!(bad), json!({ "on": bad })] {
            let message = parse(reference).expect_err(bad);
            assert!(message.contains("invalid dependency reference"), "{message}");
        }
    }
}

#[test]
fn round_trips_through_format_dependency_ref() {
    for text in [
        "auth-api",
        "auth-api@spec",
        "soft:auth-api",
        "informs:auth-api@spec#build",
        "decision:storage",
        "external:x",
    ] {
        assert_eq!(format_dependency_ref(&parse(json!(text)).expect(text)), text);
    }
}

#[test]
fn object_form_a_fully_specified_reference_parses_exactly_and_round_trips() {
    assert_eq!(
        parsed(json!({ "on": "decision:store", "type": "blocks", "requiredBy": "start" })),
        json!({ "targetKind": "decision", "key": "store", "type": "blocks", "requiredBy": "start" })
    );
    assert_eq!(
        parsed(json!({ "on": "external:vendor", "type": "soft", "requiredBy": "deploy" })),
        json!({ "targetKind": "external", "key": "vendor", "type": "soft", "requiredBy": "deploy" })
    );
    assert_eq!(
        parsed(json!({ "on": "auth-api@spec", "type": "blocks", "requiredBy": "build" })),
        json!({
            "targetKind": "work-item", "key": "auth-api", "stage": "spec", "type": "blocks", "requiredBy": "build"
        })
    );
    // `on` is trimmed.
    let trimmed = parsed(json!({ "on": "  auth-api  ", "type": "blocks", "requiredBy": "start" }));
    assert_eq!(trimmed["key"], "auth-api");
    for (reference, text) in [
        (
            json!({ "on": "decision:store", "type": "blocks", "requiredBy": "build" }),
            "decision:store#build",
        ),
        (
            json!({ "on": "auth-api", "type": "soft", "stage": "spec", "requiredBy": "build", "rationale": "r" }),
            "soft:auth-api@spec#build",
        ),
    ] {
        assert_eq!(format_dependency_ref(&parse(reference).expect(text)), text);
    }
}

#[test]
fn rejects_a_string_whose_key_stage_or_phase_is_empty() {
    for bad in ["@spec", "#build", "auth-api@", "auth-api#", "auth-api@spec#", "   "] {
        let message = parse(json!(bad)).expect_err(bad);
        assert_eq!(message, format!("invalid dependency reference '{bad}'"));
    }
    let padded = parsed(json!("  auth-api@spec  "));
    assert_eq!((&padded["key"], &padded["stage"]), (&json!("auth-api"), &json!("spec")));
}
