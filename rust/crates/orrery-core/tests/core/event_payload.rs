//! packages/core/test/event-payload.test.ts: display readers tolerate historical data without invoking
//! arbitrary string coercion.

use orrery_core::events::EventPayload;
use orrery_core::expr::{JsValue, coerce_workflow_string};
use pretty_assertions::assert_eq;
use serde_json::json;

#[test]
fn preserves_primitive_text_and_optional_field_spellings() {
    let value = json!({ "text": "ok", "count": 0, "flag": false, "nil": null });
    let p = EventPayload::new(&value);
    assert_eq!(
        ["text", "count", "flag", "nil", "missing"].map(|key| p.text(key)),
        ["ok", "0", "false", "null", "undefined"]
    );
    assert_eq!(
        ["count", "flag", "nil", "missing"].map(|key| p.optional_text(key)),
        ["", "", "", ""]
    );
    assert_eq!(p.text_up_to("missing", 5), "undef");
}

#[test]
fn does_not_expose_an_objects_contents() {
    let secret = json!({ "canary": "canary" });
    let value = json!({ "value": secret, "array": [secret] });
    let p = EventPayload::new(&value);
    assert_eq!(p.text("value"), "[invalid]");
    assert_eq!(p.text_up_to("value", 8), "[invalid]");
    assert_eq!(p.optional_text("value"), "[invalid]");
    assert_eq!(p.text("array"), "[invalid]");
    assert_eq!(p.strings("array"), ["[invalid]"]);
    assert!(!p.flag("value"));
}

#[test]
fn uses_only_own_fields_and_leaves_structured_data_intact() {
    let value = json!({ "vars": { "token": "[redacted]" } });
    let p = EventPayload::new(&value);
    assert_eq!(p.text("toString"), "undefined");
    assert_eq!(p.record("vars").keys(), ["token"]);
    assert!(std::ptr::eq(p.field("vars").unwrap(), &value["vars"]));
    assert_eq!(p.strings("vars"), ["[invalid]"]);
    assert!(p.list("vars").is_empty());
}

#[test]
fn reads_gate_options_as_the_schema_does() {
    let value = json!({ "options": [
        "ship",
        { "id": "hold", "label": "Hold", "extra": 1 },
        { "id": "", "label": "No id" },
        { "id": "x", "label": "X", "destructive": "yes" },
        { "id": "y", "label": "Y", "consequence": null },
        { "label": "Z" },
        7,
    ] });
    assert_eq!(
        EventPayload::new(&value).option_labels("options"),
        [
            "ship",
            "Hold",
            "[invalid]",
            "[invalid]",
            "[invalid]",
            "[invalid]",
            "[invalid]"
        ]
    );
}

#[test]
fn keeps_workflow_language_coercion_explicit_and_separate_from_event_display() {
    let written = [
        json!(null),
        json!(false),
        json!(0),
        json!({ "a": 1 }),
        json!([1, null, "two"]),
    ]
    .map(|value| coerce_workflow_string(&JsValue::from(&value)).to_string());
    assert_eq!(written, ["null", "false", "0", "[object Object]", "1,,two"]);
    assert_eq!(&*coerce_workflow_string(&JsValue::Undefined), "undefined");
}
