//! packages/core/test/template.test.ts.

use orrery_core::expr::JsValue;
use orrery_core::template::{
    Deliverable, RenderOptions, TemplateRegistry, parse_deliverables_block, parse_prompt_template,
    render_deliverables_block, render_template,
};
use pretty_assertions::assert_eq;
use serde_json::json;

#[test]
fn interpolates_expressions_conditionals_and_loops() {
    let body = [
        "Hi {{ workItem.title }}",
        "{{#if artifacts.spec}}spec: {{ artifacts.spec.data.risk }}{{else}}no spec{{/if}}",
        "{{#each items as it, i}}{{ i }}:{{ it }} {{/each}}",
        "{{!-- comment --}}done",
    ]
    .join("\n");
    let ctx = JsValue::from(&json!({
        "workItem": { "title": "Auth" }, "artifacts": { "spec": { "data": { "risk": "low" } } }, "items": ["a", "b"],
    }));
    let out = render_template(&body, &ctx, &RenderOptions::default()).unwrap();
    assert_eq!(out, "Hi Auth\nspec: low\n0:a 1:b \ndone");
}

#[test]
fn renders_objects_as_yaml_and_resolves_partials() {
    let mut registry = TemplateRegistry::default();
    registry
        .register_source("---\nid: p\n---\nItems:\n{{ items }}", None)
        .unwrap();
    let partials = |name: &str| registry.partial(name);
    let options = RenderOptions {
        partials: Some(&partials),
        ..Default::default()
    };
    let ctx = JsValue::from(&json!({ "items": { "a": 1 } }));
    assert_eq!(render_template("{{> p}}", &ctx, &options).unwrap(), "Items:\na: 1");
}

#[test]
fn fails_on_unbalanced_blocks() {
    let ctx = JsValue::from(&json!({}));
    let error = render_template("{{#if x}}", &ctx, &RenderOptions::default()).unwrap_err();
    assert!(error.message().contains("unclosed"), "{error}");
}

#[test]
fn parses_template_front_matter() {
    let template = parse_prompt_template("---\nid: sdlc/plan\nrequires: [intent]\n---\nBody {{ x }}", None).unwrap();
    assert_eq!(template.id, "sdlc/plan");
    assert_eq!(template.requires, ["intent"]);
    assert_eq!(template.body, "Body {{ x }}");
}

#[test]
fn round_trips_the_deliverables_block() {
    let item = Deliverable {
        kind: "spec".into(),
        name: None,
        path: "/w/spec.md".into(),
        required: true,
        media_type: None,
        required_fields: Some(vec!["status".into()]),
        field_values: None,
    };
    let block = render_deliverables_block(std::slice::from_ref(&item));
    assert!(block.contains("## Deliverables"));
    assert_eq!(
        parse_deliverables_block(&format!("prompt text\n\n{block}")).unwrap(),
        [item]
    );
}

/// Node runs out of stack at some depth and throws; the same text must not end the daemon.
#[test]
fn refuses_blocks_nested_too_deeply() {
    let nested = |n: usize| format!("{}x{}", "{{#if yes}}".repeat(n), "{{/if}}".repeat(n));
    let context = JsValue::from(&json!({ "yes": true }));
    let render = |body: &str| render_template(body, &context, &RenderOptions::default());
    assert_eq!(render(&nested(200)).unwrap(), "x");
    assert_eq!(
        render(&nested(50_000)).unwrap_err().to_string(),
        "Maximum call stack size exceeded"
    );
}

#[test]
fn writes_the_numbers_that_json_does_not_have() {
    let ctx = JsValue::from(&json!({}));
    for (template, written) in [
        ("{{ [0/0] }}", "- .nan"),
        ("{{ [1/0, -1/0] }}", "- .inf\n- -.inf"),
        ("{{ [0 * -1, 1.5] }}", "- -0\n- 1.5"),
        ("{{ 0 * -1 }}", "0"),
    ] {
        assert_eq!(
            render_template(template, &ctx, &RenderOptions::default()).unwrap(),
            written
        );
    }
}

#[test]
fn a_date_of_a_yaml_file_has_no_properties() {
    let vars = orrery_core::util::yaml::parse("since: !!timestamp 2024-01-01\n").unwrap();
    let ctx = JsValue::from(&json!({ "vars": vars }));
    for template in ["{{#if vars.since}}yes{{/if}}", "{{ vars.since.length }}"] {
        assert_eq!(render_template(template, &ctx, &RenderOptions::default()).unwrap(), "");
    }
}
