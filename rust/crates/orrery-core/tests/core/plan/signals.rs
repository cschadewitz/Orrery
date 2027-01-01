use std::rc::Rc;

use orrery_core::plan::{PlanSignals, SignalArtifact, SignalExtractor, extract_plan_signals, slugify};
use orrery_js::json;
use orrery_model::{PLAN_KEY_SCHEMA, RiskInput, SLUG_MAX_LENGTH};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn signals(kind: &str, data: Value, extractors: &[SignalExtractor]) -> PlanSignals {
    let data = json::from_value(data).expect("front matter");
    let artifact = SignalArtifact {
        kind,
        name: kind,
        data: &data,
    };
    extract_plan_signals(artifact, extractors)
}

#[test]
fn slugifies_without_a_leading_or_trailing_hyphen_even_when_cut() {
    assert_eq!(slugify("  Where do Sessions live?  "), "where-do-sessions-live");
    // 47 a's, so the cut lands on the "-".
    let long = slugify(&format!("{} bbbbbbbb", "a".repeat(47)));
    assert_eq!(long, "a".repeat(47));
    assert!(long.len() <= 48);
    assert_eq!(slugify("***"), "item");
}

#[test]
fn bounds_authored_plan_keys_the_way_slugify_bounds_generated_ones() {
    let accepts = |key: &str| PLAN_KEY_SCHEMA.accepts(&json!(key));
    let longest = SLUG_MAX_LENGTH as usize;
    assert!(accepts(&"a".repeat(longest)));
    assert!(!accepts(&"a".repeat(longest + 1)));
    assert!(!accepts("auth-"));
    assert!(!accepts("-auth"));
    assert!(accepts("auth-flow"));
    // Anything slugify produces is a valid key.
    for text in [
        "  Where do Sessions live?  ",
        &format!("{} bbbbbbbb", "a".repeat(47)),
        &"x".repeat(200),
        "***",
    ] {
        assert!(accepts(&slugify(text)), "{text}");
    }
}

#[test]
fn lifts_risks_decisions_and_dependencies_from_generic_front_matter() {
    let data = json!({
        "status": "ready",
        "risks": [
            "Flaky integration tests",
            { "key": "pii", "title": "PII in logs", "likelihood": 2, "impact": 5, "affects": ["api"] },
        ],
        "dependencies": [
            "billing@spec",
            { "on": "auth", "requiredBy": "build" },
            42,
            "@spec",
            "decision:",
            { "on": "soft:x", "type": "blocks" },
        ],
        "decisions": [
            { "key": "cache", "title": "Cache layer", "options": [{ "key": "redis", "name": "Redis" }], "chosen": "redis" },
        ],
    });
    let found = signals("spec", data, &[]);
    let risks: Vec<&str> = found.risks.iter().map(|risk| risk.key.as_str()).collect();
    assert_eq!(risks, ["flaky-integration-tests", "pii"]);
    assert_eq!(
        json::to_value(&found.dependencies),
        json!(["billing@spec", { "on": "auth", "requiredBy": "build" }])
    );
    assert_eq!(found.decisions[0].key, "cache");
    assert_eq!(found.decisions[0].chosen.as_deref(), Some("redis"));
    assert_eq!(
        found.issues,
        [
            "dependencies[2]: not a dependency reference",
            "dependencies[3]: invalid dependency reference '@spec'",
            "dependencies[4]: invalid dependency reference 'decision:'",
            "dependencies[5]: invalid dependency reference 'soft:x': type 'soft' conflicts with type 'blocks'",
        ]
    );
}

#[test]
fn reads_risk_registers_and_decision_matrices() {
    let register = json!({ "risks": [{ "key": "a", "title": "A" }] });
    assert_eq!(signals("risk-register", register, &[]).risks.len(), 1);
    let malformed = signals("risk-register", json!({ "risks": [{ "title": 5 }] }), &[]);
    assert!(malformed.issues[0].contains("risk-register"), "{:?}", malformed.issues);
    let matrix = json!({ "key": "k", "title": "K", "options": [{ "key": "x", "name": "X" }] });
    assert_eq!(signals("decision-matrix", matrix, &[]).decisions.len(), 1);
}

#[test]
fn runs_extra_extractors() {
    let extractor: SignalExtractor = Rc::new(|_| {
        let mut risk = RiskInput::new("review-blockers".to_owned(), "Blocking review findings".to_owned());
        risk.likelihood = Some(3);
        risk.impact = Some(3);
        Some(PlanSignals {
            risks: vec![risk],
            ..PlanSignals::default()
        })
    });
    let found = signals("review", json!({ "blocking": 2 }), &[Rc::new(|_| None), extractor]);
    assert_eq!(found.risks[0].key, "review-blockers");
}
