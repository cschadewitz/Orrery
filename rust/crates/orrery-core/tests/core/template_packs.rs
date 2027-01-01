//! packages/core/test/template-packs.test.ts (#191).

use orrery_core::config::parse_orrery_config;
use orrery_core::expr::JsValue;
use orrery_core::template::{RenderOptions, TemplateRegistry, load_templates, render_template};
use orrery_core::workflow::load_workflows;
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::support::repo_root;

/// With the shipped `strict` pack selected, the ai-sdlc review node renders from `strict/sdlc/review` and
/// every other node from the base set, loaded through the default `templates` glob, so the pack ships
/// without any configuration change.
#[test]
fn renders_the_review_node_from_the_pack_and_every_other_ai_sdlc_node_from_the_base_set() {
    let config = parse_orrery_config(&json!({})).unwrap();
    let templates = load_templates(&config.templates, &repo_root()).unwrap();
    let workflows = load_workflows(&config.workflows, &repo_root()).unwrap();
    let nodes = orrery_js::json::to_value(&workflows.get("ai-sdlc").unwrap().nodes);
    let used: Vec<&str> = nodes
        .as_object()
        .unwrap()
        .values()
        .filter_map(|node| node["template"].as_str())
        .collect();
    assert!(used.contains(&"sdlc/review") && used.len() > 1, "{used:?}");
    for id in used {
        let picked = templates.get_in_pack(id, Some("strict")).unwrap();
        let partial = |name: &str| templates.partial(name);
        let options = RenderOptions {
            partials: Some(&partial),
            ..RenderOptions::default()
        };
        let render = |body: &str| render_template(body, &JsValue::from(&json!({})), &options).unwrap();
        let rendered = render(&picked.body);
        if id == "sdlc/review" {
            assert_eq!(picked.id, "strict/sdlc/review");
            assert!(rendered.contains("strict** review pack"));
        } else {
            assert_eq!(picked.id, id);
            assert_eq!(rendered, render(&templates.get(id).unwrap().body));
            assert!(!rendered.contains("strict** review pack"));
        }
    }
    assert_eq!(templates.pack_overrides("strict"), ["sdlc/review"]);
}

#[test]
fn falls_back_to_the_base_id_when_the_pack_has_no_such_template_and_without_a_pack() {
    let mut registry = TemplateRegistry::default();
    for source in [
        "---\nid: a\n---\nbase a",
        "---\nid: b\n---\nbase b",
        "---\nid: p/a\n---\npack a",
    ] {
        registry.register_source(source, None).unwrap();
    }
    let body = |id: &str, pack: Option<&str>| registry.get_in_pack(id, pack).unwrap().body.clone();
    assert_eq!(body("a", Some("p")), "pack a");
    assert_eq!(body("b", Some("p")), "base b");
    assert_eq!(body("a", None), "base a");
    assert_eq!(registry.pack_overrides("p"), ["a"]);
    assert!(registry.pack_overrides("q").is_empty());
    let error = registry.get_in_pack("c", Some("p")).unwrap_err();
    assert_eq!(error.message(), "template 'c' not registered");
}
