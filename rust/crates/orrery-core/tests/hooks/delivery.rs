//! `hooks-delivery-1931.test.ts` (#1931): the payload mode every envelope names, what a summary envelope
//! cannot hold, and the last check an envelope passes before it leaves Orrery: redacted, true to its mode,
//! within its byte bound, measured on its exact canonical bytes.

use std::fs;

use orrery_base::{Json, json};
use orrery_core::hooks::*;
use orrery_js::json::{stringify, stringify_indent};
use orrery_model::{
    HOOK_DEFINITION_SCHEMA, HOOK_DELIVERY_ENVELOPE_SCHEMA, HOOK_DELIVERY_ENVELOPE_SCHEMAS, HOOK_ENVELOPE_SCHEMA,
    HOOK_ENVELOPE_SCHEMAS,
};

use crate::support::*;

/// An envelope of fixtures/hooks-delivery.
fn delivery(name: &str) -> Json {
    fixture(&format!("hooks-delivery/{name}"))
}

fn joined(checked: Result<DeliverableHookEnvelope, Vec<String>>) -> String {
    checked.err().map_or_else(String::new, |problems| problems.join("; "))
}

/// Why `envelope` may not be sent; empty when it may.
fn problems(envelope: &Json) -> String {
    joined(check_deliverable_hook_envelope(envelope))
}

fn byte_problems(bytes: impl Into<Vec<u8>>) -> String {
    joined(check_deliverable_hook_bytes(bytes.into()))
}

mod the_payload_mode {
    use super::*;

    #[test]
    fn it_is_spelled_as_a_definitions_setting_and_every_envelope_names_it() {
        let modes: Vec<&str> = HookPayloadMode::ALL.iter().map(|mode| mode.as_str()).collect();
        assert_eq!(modes, ["summary", "full"]);
        let hook = |payload: &str| {
            json!({
                "id": "a",
                "event": "run.started",
                "command": { "program": "/opt/hooks/a.sh" },
                "payload": payload,
            })
        };
        for mode in modes {
            assert!(HOOK_DEFINITION_SCHEMA.accepts(&hook(mode)), "{mode}");
        }
        assert!(!HOOK_DEFINITION_SCHEMA.accepts(&hook("metadata")));

        for event in HOOK_EVENTS {
            assert_eq!(golden(event.as_str())["payloadMode"], "summary", "{event}");
        }
        assert!(!HOOK_ENVELOPE_SCHEMA.accepts(&delivery("invalid.no-payload-mode.tool.pre.json")));
        let metadata = with(&golden("tool.pre"), json!({ "payloadMode": "metadata" }));
        assert!(!HOOK_ENVELOPE_SCHEMA.accepts(&metadata));
    }

    #[test]
    fn a_summary_envelope_has_nowhere_to_put_content_text() {
        for (event, field) in [
            ("prompt.pre", "prompt"),
            ("tool.post", "output"),
            ("memory.admitting", "text"),
        ] {
            let carrying = edited(&golden(event), |envelope| {
                envelope["payload"][field]["text"] = json!("the content");
            });
            let said = messages(&HOOK_ENVELOPE_SCHEMA, &carrying);
            assert!(said.contains("Unrecognized key: \"text\""), "{event}: {said}");
            assert!(!HOOK_ENVELOPE_SCHEMAS.get(event).unwrap().accepts(&carrying), "{event}");
            // The same payload is a full envelope's to carry.
            let full = with(&carrying, json!({ "payloadMode": "full" }));
            assert!(HOOK_ENVELOPE_SCHEMA.accepts(&full), "{event}");
        }
    }

    #[test]
    fn a_summary_envelopes_paths_are_workspace_relative_or_outside() {
        let with_paths = |paths: Json, mode: &str| {
            edited(&golden("permission.request"), |envelope| {
                envelope["payloadMode"] = json!(mode);
                envelope["payload"]["paths"] = paths;
            })
        };
        let relative = json!(["src/a.ts", "<outside>", ".", "a:b"]);
        assert!(HOOK_ENVELOPE_SCHEMA.accepts(&with_paths(relative, "summary")));
        for path in ["/etc/hosts", "\\\\server\\share\\x", "C:\\Users\\x", "c:/x"] {
            let refused = with_paths(json!(["src/a.ts", path]), "summary");
            let issues = issues(&HOOK_ENVELOPE_SCHEMA, &refused);
            assert!(
                issues[0].1.contains("absolute paths need payload: full"),
                "{path}: {issues:?}"
            );
            assert!(
                HOOK_ENVELOPE_SCHEMA.accepts(&with_paths(json!([path]), "full")),
                "{path}"
            );
        }
    }
}

#[test]
fn each_golden_envelope_is_deliverable_as_itself_and_as_its_canonical_bytes() {
    for event in HOOK_EVENTS {
        let envelope = golden(event.as_str());
        let checked = check_deliverable_hook_envelope(&envelope).unwrap();
        assert_eq!(checked.envelope, envelope);
        assert_eq!(checked.bytes, serialize_hook_envelope(&envelope));
        assert_eq!(
            String::from_utf8(checked.bytes.clone()).unwrap(),
            canonical_hook_json(&envelope)
        );
        assert_eq!(
            check_deliverable_hook_bytes(checked.bytes.clone()).unwrap().bytes,
            checked.bytes
        );
        let own = HOOK_DELIVERY_ENVELOPE_SCHEMAS.get(event.as_str()).unwrap();
        assert!(own.accepts(&envelope), "{event}");
    }
}

#[test]
fn every_fixture_is_delivered_or_refused_as_its_name_says() {
    const UNREDACTED: &str = "limits.redacted: an envelope leaves Orrery only once every string";
    let expected = [
        (
            "invalid.absolute-path-in-summary.permission.request.json",
            Some("payload.paths.1: "),
        ),
        ("invalid.no-payload-mode.tool.pre.json", Some("payloadMode")),
        (
            "invalid.text-in-summary.prompt.pre.json",
            Some("payload.prompt: Unrecognized key: \"text\""),
        ),
        (
            "invalid.text-in-summary.tool.post.json",
            Some("payload.output: Unrecognized key: \"text\""),
        ),
        ("invalid.unredacted.full.tool.post.json", Some(UNREDACTED)),
        ("invalid.unredacted.tool.post.json", Some(UNREDACTED)),
        ("valid.full.artifact.recorded.json", None),
        ("valid.full.permission.request.json", None),
        ("valid.full.prompt.pre.json", None),
    ];
    let files = json_files("packages/core/test/fixtures/hooks-delivery");
    assert_eq!(files, expected.map(|(name, _)| name));
    for (name, problem) in expected {
        let envelope = delivery(name);
        let Some(problem) = problem else {
            assert_eq!(problems(&envelope), "", "{name}");
            assert_eq!(HOOK_DELIVERY_ENVELOPE_SCHEMA.parse(&envelope).unwrap(), envelope);
            continue;
        };
        for said in [problems(&envelope), byte_problems(serialize_hook_envelope(&envelope))] {
            assert!(said.contains(problem), "{name}: {said}");
            if name.contains("absolute-path") {
                assert!(said.contains("absolute paths need payload: full"), "{said}");
            }
        }
    }
    // Unredacted is the shape of an envelope, but never one that may be sent.
    assert!(HOOK_ENVELOPE_SCHEMA.accepts(&delivery("invalid.unredacted.tool.post.json")));
}

#[test]
fn an_envelope_serializes_byte_for_byte_as_the_canonical_fixture_and_those_bytes_are_taken_as_they_are() {
    for name in ["valid.full.prompt.pre", "valid.full.artifact.recorded"] {
        let file = repository("packages/core/test/fixtures/hooks-delivery").join(format!("{name}.bytes"));
        let bytes = fs::read(file).unwrap();
        let envelope = delivery(&format!("{name}.json"));
        assert_eq!(serialize_hook_envelope(&envelope), bytes, "{name}");
        let checked = check_deliverable_hook_bytes(bytes.clone()).unwrap();
        assert_eq!((checked.bytes, checked.envelope), (bytes, envelope), "{name}");
    }
}

#[test]
fn an_artifact_is_delivered_without_the_stores_digest_in_either_mode() {
    let summary = golden("artifact.recorded");
    for envelope in [&summary, &delivery("valid.full.artifact.recorded.json")] {
        assert!(envelope["payload"].get("digest").is_none());
        assert_eq!(problems(envelope), "");
        let text = canonical_hook_json(envelope);
        assert!(!text.contains("digest") && !text.contains("sha256:"), "{text}");
    }
    // Optional, not forbidden: the shape still takes one, should a verified final-redaction path ever
    // produce it. None does in version 1, and the envelope builder never sends one.
    let with_digest = edited(&summary, |envelope| {
        envelope["payload"]["digest"] = json!(format!("sha256:{}", "0".repeat(64)));
    });
    assert_eq!(problems(&with_digest), "");
}

#[test]
fn bytes_that_are_not_exactly_the_canonical_json_of_what_they_hold_are_refused() {
    let envelope = delivery("valid.full.prompt.pre.json");
    let canonical = canonical_hook_json(&envelope);
    assert_eq!(byte_problems(canonical.as_bytes()), "");
    for text in [
        // Keys in the order of the file.
        stringify(&envelope),
        stringify_indent(&envelope, 2),
        format!("{canonical}\n"),
        format!("\u{feff}{canonical}"),
    ] {
        let said = byte_problems(text.as_bytes());
        assert!(
            said.contains("not its canonical JSON") || said.contains("not one JSON document"),
            "{said}"
        );
    }
    for bytes in [format!("{canonical}{canonical}").into_bytes(), vec![0x7b, 0xff, 0x7d]] {
        assert!(byte_problems(bytes).contains("not one JSON document in UTF-8"));
    }
}

/// `fill(base, filler)` with as many single-byte characters as make it exactly `size` bytes long.
fn sized(base: &Json, fill: fn(&Json, &str) -> Json, size: usize) -> Json {
    let empty = serialize_hook_envelope(&fill(base, "")).len();
    fill(base, &"a".repeat(size - empty))
}

/// `envelope` with `text` as its prompt, of a fixed length, so that the text alone moves the size.
fn full_text(envelope: &Json, text: &str) -> Json {
    edited(envelope, |envelope| {
        envelope["payload"]["prompt"]["length"] = json!(9_999_999);
        envelope["payload"]["prompt"]["text"] = json!(text);
    })
}

fn one_path(envelope: &Json, path: &str) -> Json {
    edited(envelope, |envelope| {
        envelope["payload"]["paths"] = json!([format!("p{path}")]);
    })
}

mod byte_bounds_on_the_canonical_bytes {
    use super::*;

    #[test]
    fn a_full_envelope_is_at_most_1_mib() {
        let bound = hook_envelope_byte_limit(HookPayloadMode::Full);
        assert_eq!(bound, 1024 * 1024);
        assert_eq!(bound, HOOK_LIMITS.envelope_full_bytes);
        let base = delivery("valid.full.prompt.pre.json");
        let at_bound = sized(&base, full_text, bound);
        assert_eq!(serialize_hook_envelope(&at_bound).len(), bound);
        assert_eq!(problems(&at_bound), "");
        assert_eq!(byte_problems(serialize_hook_envelope(&at_bound)), "");
        let over = sized(&base, full_text, bound + 1);
        let said = problems(&over);
        let expected = format!(
            "{} bytes as canonical JSON; a full envelope is at most {bound}",
            bound + 1
        );
        assert!(said.contains(&expected), "{said}");
        assert!(byte_problems(serialize_hook_envelope(&over)).contains("a full envelope is at most"));
    }

    #[test]
    fn they_count_utf_8_bytes_and_not_characters() {
        let bound = hook_envelope_byte_limit(HookPayloadMode::Full);
        let base = delivery("valid.full.prompt.pre.json");
        let empty = serialize_hook_envelope(&full_text(&base, "")).len();
        // Fewer characters than the bound has bytes, but two bytes each.
        let wide = full_text(&base, &"é".repeat((bound - empty).div_ceil(2) + 1));
        assert!(orrery_js::string::len(&canonical_hook_json(&wide)) < bound);
        assert!(problems(&wide).contains("a full envelope is at most"));
    }

    #[test]
    fn a_summary_envelope_is_at_most_64_kib_even_where_a_full_one_would_fit() {
        let bound = hook_envelope_byte_limit(HookPayloadMode::Summary);
        assert_eq!(bound, HOOK_LIMITS.envelope_bytes);
        let base = golden("tool.pre");
        let at_bound = sized(&base, one_path, bound);
        assert_eq!(serialize_hook_envelope(&at_bound).len(), bound);
        assert_eq!(problems(&at_bound), "");
        let over = sized(&base, one_path, bound + 1);
        assert!(problems(&over).contains("a summary envelope is at most 65536"));
        assert_eq!(problems(&with(&over, json!({ "payloadMode": "full" }))), "");
        // The structural schema says nothing about size; the delivery schema does.
        assert!(HOOK_ENVELOPE_SCHEMA.accepts(&over));
        assert!(!HOOK_DELIVERY_ENVELOPE_SCHEMA.accepts(&over));
        let own = HOOK_DELIVERY_ENVELOPE_SCHEMAS.get("tool.pre").unwrap();
        assert!(!own.accepts(&over));
    }
}

#[test]
fn a_refusal_names_fields_and_never_their_values() {
    let envelope = delivery("invalid.text-in-summary.prompt.pre.json");
    let refused = check_deliverable_hook_envelope(&envelope).unwrap_err();
    // Exactly the field, so nothing of the text it held.
    assert_eq!(refused, ["payload.prompt: Unrecognized key: \"text\""]);
}
