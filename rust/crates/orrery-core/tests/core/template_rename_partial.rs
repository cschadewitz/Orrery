//! packages/core/test/template-rename-partial.test.ts (#1606).

use orrery_core::template::{rename_partial, template_references};
use pretty_assertions::assert_eq;

#[test]
fn renames_exactly_the_partial_tags_that_name_the_id_keeping_every_other_byte() {
    let src = "A {{> base }} B {{>base}} {{> base/x}} {{ base }} {{!-- {{> base}} --}} {{#if x}}{{>  base  }}{{/if}}";
    let out = rename_partial(src, "base", "next");
    assert_eq!(out.count, 3);
    assert_eq!(
        out.text,
        "A {{> next }} B {{>next}} {{> base/x}} {{ base }} {{!-- {{> base}} --}} {{#if x}}{{>  next  }}{{/if}}"
    );
    let mut references: Vec<String> = template_references(&out.text).unwrap().into_iter().collect();
    references.sort();
    assert_eq!(references, ["base/x", "next"]);
}

#[test]
fn leaves_text_without_the_partial_alone() {
    let out = rename_partial("plain {{ value }}", "base", "next");
    assert_eq!((out.text.as_str(), out.count), ("plain {{ value }}", 0));
}
