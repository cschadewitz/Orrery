//! packages/core/test/template-packs.test.ts (#191).

use orrery_core::template::TemplateRegistry;
use pretty_assertions::assert_eq;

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
