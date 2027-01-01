//! Prompt templates against what the TypeScript renders (rust/vectors/core/template.rec.mjs).

use std::collections::HashMap;

use orrery_core::expr::JsValue;
use orrery_core::template::{
    Deliverable, RenderOptions, check_template, compose_agent_prompt, parse_each_tag, parse_prompt_template,
    rename_partial, render_deliverables_block, render_template, scan_tags, template_references,
};
use orrery_vectors::Answer;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::expr_vectors::refusal;

#[derive(Deserialize)]
struct Context {
    context: Value,
    partials: HashMap<String, String>,
    data: Value,
}

fn context() -> Context {
    orrery_vectors::load("core/template.context").cases()[0].answer.output()
}

fn check_rendered(vectors: &str, context: &Value, partials: &HashMap<String, String>) {
    let context = JsValue::from(context);
    let find = |name: &str| partials.get(name).cloned();
    let options = RenderOptions {
        partials: Some(&find),
        ..RenderOptions::default()
    };
    orrery_vectors::load(vectors).check(
        |case| match render_template(&case.input::<String>(), &context, &options) {
            Ok(text) => Answer::json(&text),
            Err(error) => refusal(&error),
        },
    );
}

#[test]
fn renders_what_typescript_renders() {
    let Context { context, partials, .. } = context();
    check_rendered("core/template.render", &context, &partials);
}

#[test]
fn renders_data_as_the_yaml_typescript_writes() {
    let Context { data, partials, .. } = context();
    check_rendered("core/template.data", &data, &partials);
}

#[test]
fn finds_the_same_tags() {
    orrery_vectors::load("core/template.scan").check(|case| {
        let text: String = case.input();
        let tags: Vec<(&str, &str)> = scan_tags(&text)
            .map(|tag| (&text[tag.index..tag.end], tag.inner))
            .collect();
        Answer::json(&tags)
    });
}

#[test]
fn reads_each_tags_alike() {
    orrery_vectors::load("core/template.each").check(|case| match parse_each_tag(&case.input::<String>()) {
        Some(tag) => Answer::json(&(tag.src, tag.item_var, tag.index_var)),
        None => Answer::undefined(),
    });
}

#[derive(Serialize)]
struct Read {
    issue: Option<String>,
    references: Value,
    renamed: usize,
    text: String,
}

#[test]
fn checks_and_renames_alike() {
    orrery_vectors::load("core/template.read").check(|case| {
        let body: String = case.input();
        let renamed = rename_partial(&body, "sign", "sign-off");
        Answer::json(&Read {
            issue: check_template(&body),
            references: match template_references(&body) {
                Ok(names) => names.into(),
                Err(error) => error.message().into(),
            },
            renamed: renamed.count,
            text: renamed.text,
        })
    });
}

#[derive(Deserialize)]
struct Task {
    task: String,
    items: Vec<Deliverable>,
}

#[derive(Serialize)]
struct Prompt {
    block: String,
    prompt: String,
}

#[test]
fn writes_the_same_deliverables_block() {
    orrery_vectors::load("core/template.deliverables").check(|case| {
        let Task { task, items } = case.input();
        Answer::json(&Prompt {
            block: render_deliverables_block(&items),
            prompt: compose_agent_prompt(&task, &items),
        })
    });
}

#[test]
fn reads_and_refuses_a_file_alike() {
    #[derive(Deserialize)]
    struct File {
        text: String,
        id: Option<String>,
    }
    orrery_vectors::load("core/template.file").check(|case| {
        let File { text, id } = case.input();
        match parse_prompt_template(&text, id.as_deref()) {
            Ok(template) => Answer::json(&template),
            Err(error) => refusal(&error),
        }
    });
}
