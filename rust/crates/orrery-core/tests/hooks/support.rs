//! What the hook contract's suites share.

use std::fs;
use std::path::PathBuf;

use orrery_base::Json;
use orrery_core::hooks::{HookDefinition, format_hook_issue_path};
use orrery_js::json::parse;
use orrery_model::HOOK_DEFINITION_SCHEMA;
use orrery_schema::{Schema, Segment, ZodError};

pub fn repository(path: &str) -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../..")).join(path)
}

/// A fixture of packages/core/test/fixtures.
pub fn fixture(path: &str) -> Json {
    let file = repository("packages/core/test/fixtures").join(path);
    parse(&fs::read_to_string(file).unwrap()).unwrap()
}

/// The golden envelope of `event`.
pub fn golden(event: &str) -> Json {
    fixture(&format!("hooks/{event}.json"))
}

/// The files of `folder` that end in `.json`, in name order.
pub fn json_files(folder: &str) -> Vec<String> {
    let entries = fs::read_dir(repository(folder)).unwrap();
    let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let mut names: Vec<String> = names.filter(|name| name.ends_with(".json")).collect();
    names.sort();
    names
}

/// `base` with the members of `change`.
pub fn with(base: &Json, change: Json) -> Json {
    let mut whole = base.clone();
    let Json::Object(change) = change else {
        panic!("{change} is no object");
    };
    whole.as_object_mut().unwrap().extend(change);
    whole
}

/// `value` with `change` made to it.
pub fn edited(value: &Json, change: impl FnOnce(&mut Json)) -> Json {
    let mut whole = value.clone();
    change(&mut whole);
    whole
}

/// Each issue as `orrery validate` prints it.
pub fn issues_of(error: &ZodError) -> Vec<(String, String)> {
    let issues = error.issues.iter().map(|issue| {
        let path = issue.path.iter().map(|segment| match segment {
            Segment::Key(key) => key.as_str().into(),
            Segment::Index(index) => (*index).into(),
        });
        (format_hook_issue_path(&path.collect::<Vec<_>>()), issue.message.clone())
    });
    issues.collect()
}

/// Why `schema` refuses `value`; empty when it does not.
pub fn issues(schema: &Schema, value: &Json) -> Vec<(String, String)> {
    schema
        .safe_parse(value)
        .err()
        .map_or_else(Vec::new, |error| issues_of(&error))
}

pub fn paths(issues: &[(String, String)]) -> Vec<&str> {
    issues.iter().map(|(path, _)| path.as_str()).collect()
}

/// The messages of `issues`, in one text.
pub fn messages(schema: &Schema, value: &Json) -> String {
    let messages: Vec<String> = issues(schema, value).into_iter().map(|(_, message)| message).collect();
    messages.join("; ")
}

/// A hook definition its schema accepts.
pub fn definition(value: &Json) -> HookDefinition {
    HOOK_DEFINITION_SCHEMA.read(value).unwrap()
}
