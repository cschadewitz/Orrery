//! From packages/engine/test/dry-run.test.ts: the parts of a dry run that need no orchestrator.

use orrery_engine::dry_run::{SimulatedPromptCollector, cut_to_json_bytes, json_bytes, placeholder_artifact};
use orrery_js::json::{from_value, to_value};
use orrery_model::{ArtifactSpec, DRY_RUN_MAX_PROMPT_BYTES, DRY_RUN_MAX_PROMPTS_BYTES};
use pretty_assertions::assert_eq;
use serde_json::json;

#[test]
fn a_placeholder_satisfies_the_steps_validation() {
    let spec: ArtifactSpec = from_value(json!({
        "kind": "spec",
        "path": "spec.md",
        "required": true,
        "validate": {
            "requiredFields": ["status", "risk"],
            "fieldValues": { "risk": ["low", "high"] },
            "minBodyLength": 200,
        },
    }))
    .unwrap();
    let text = placeholder_artifact(&spec, "design");
    assert!(text.contains(r#""risk": "low""#), "{text}");
    assert!(text.contains(r#""status": "dry-run""#), "{text}");
    assert!(text.split("---\n").nth(2).unwrap().trim().len() > 200, "{text}");
}

#[test]
fn json_bytes_count_escapes_and_multibyte_characters() {
    assert_eq!(json_bytes("abc"), 5);
    assert_eq!(json_bytes("é"), 4);
    assert_eq!(json_bytes("😀"), 6);
    assert_eq!(json_bytes("\"\n"), 6);
    assert_eq!(json_bytes("\u{1}"), 8);
}

#[test]
fn a_cut_is_the_longest_prefix_that_fits_and_never_splits_a_character() {
    assert_eq!(cut_to_json_bytes("short", 64), "short");
    // "a😀" is 1 + 4 bytes plus quotes: 7 fits, 6 cannot hold the emoji or half of it.
    assert_eq!(cut_to_json_bytes("a😀b", 7), "a😀");
    assert_eq!(cut_to_json_bytes("a😀b", 6), "a");
    assert_eq!(cut_to_json_bytes("éé", 5), "é");
    // A control character takes six bytes; a quote or newline two.
    assert_eq!(cut_to_json_bytes("a\u{1}", 8), "a");
    assert_eq!(cut_to_json_bytes("a\"b", 5), "a\"");
    assert_eq!(cut_to_json_bytes("a\"b", 4), "a");
    let texts = [
        "😀".repeat(500),
        "\u{1}".repeat(500),
        "\"\\\n".repeat(500),
        "éa😀\t".repeat(300),
    ];
    for text in &texts {
        for max in [2, 3, 17, 101, 1_000] {
            let cut = cut_to_json_bytes(text, max);
            assert!(json_bytes(cut) <= max);
            assert!(text.starts_with(cut));
            // The longest: one more character would not fit.
            let next: String = text.chars().take(cut.chars().count() + 1).collect();
            assert!(json_bytes(&next) > max);
        }
    }
}

#[test]
fn the_whole_value_stays_under_its_bound_and_counts_the_visits_left_out() {
    let collector = SimulatedPromptCollector::default();
    let heavy = "\u{1}😀".repeat(DRY_RUN_MAX_PROMPT_BYTES as usize);
    for index in 0..20 {
        collector.record("run_1", &format!("step-{index}"), &heavy);
    }
    let value = collector.value();
    assert!(json_bytes(&value) <= DRY_RUN_MAX_PROMPTS_BYTES as usize);
    assert!(!value.prompts.is_empty());
    assert_eq!(value.prompts.len() as i64 + value.omitted, 20);
    for prompt in &value.prompts {
        assert!(prompt.truncated);
        assert!(json_bytes(&prompt.text) <= DRY_RUN_MAX_PROMPT_BYTES as usize);
    }
    // A short prompt is returned whole.
    let small = SimulatedPromptCollector::default();
    small.record("run_1", "s", "Say \"hi\".");
    let expected = json!({
        "prompts": [{ "runId": "run_1", "nodeId": "s", "text": "Say \"hi\"." }],
        "omitted": 0,
    });
    assert_eq!(to_value(&small.value()), expected);
}
