//! From packages/protocol/test/agent-ui-spec.test.ts and agent-ui-hostile-1975.test.ts: every fixture
//! under packages/protocol/fixtures/agent-ui-v1, the hostile inputs and changed specs, answered as the
//! TypeScript answers them.

use std::path::PathBuf;

use orrery_vectors::{Answer, Oracle};
use serde::Deserialize;
use serde_json::json;

use super::*;
use crate::agent_ui_catalog::{UI_COMPONENTS, UI_DATA_SOURCES};
use crate::agent_ui_limits::{ui_inert_text, ui_text_problem};

fn read(file: &str) -> Value {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../packages/protocol/fixtures/agent-ui-v1");
    json::parse(&std::fs::read_to_string(root.join(file)).unwrap()).unwrap()
}

fn mode(name: &str) -> NewerMinor {
    match name {
        "refuse" => NewerMinor::Refuse,
        "placeholder" => NewerMinor::Placeholder,
        other => panic!("{other}"),
    }
}

fn said(result: &Result<ValidUiSpec, Vec<UiSpecIssue>>) -> Value {
    match result {
        Ok(valid) => json!({ "warnings": valid.warnings }),
        Err(issues) => json!({ "issues": issues }),
    }
}

fn both(input: &Value) -> Answer {
    Answer::Output(json::stringify(&json!({
        "writer": said(&validate_ui_spec(input, NewerMinor::Refuse)),
        "reader": said(&validate_ui_spec(input, NewerMinor::Placeholder)),
    })))
}

fn valid(input: &Value) -> UiReadSpec {
    validate_ui_spec(input, NewerMinor::Refuse).unwrap().spec
}

#[test]
fn answers_every_fixture_as_typescript_does() {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Input {
        file: String,
        newer_minor: String,
    }
    orrery_vectors::load("protocol/agent_ui.fixtures").check(|case| {
        let input: Input = case.input();
        let spec = read(&input.file);
        let result = validate_ui_spec(&spec, mode(&input.newer_minor));
        let mut answer = said(&result);
        if let Ok(valid) = &result {
            let nodes: Vec<String> = ui_nodes(&valid.spec.root)
                .map(|entry| format!("{} {} {}", entry.node.id(), entry.path, entry.depth))
                .collect();
            let sources: Vec<Value> = ui_spec_sources(&valid.spec.data)
                .map(|from| match from.permission {
                    Some(permission) => {
                        json!({ "binding": from.binding, "source": from.source, "permission": permission })
                    }
                    None => json!({ "binding": from.binding, "source": from.source }),
                })
                .collect();
            answer["spec"] = serde_json::to_value(&valid.spec).unwrap();
            answer["nodes"] = json!(nodes);
            answer["sources"] = json!(sources);
        }
        Answer::Output(json::stringify(&answer))
    });
}

#[test]
fn answers_hostile_inputs_as_typescript_does() {
    orrery_vectors::load("protocol/agent_ui.inputs").check(|case| both(&json::parse(&case.input).unwrap()));
    // `undefined` in the TypeScript: a request without a spec.
    let issues = validate_ui_spec(None, NewerMinor::Refuse).unwrap_err();
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].code, UiSpecIssueCode::NotJson);
    assert_eq!(
        issues[0].message,
        "a spec is plain JSON: objects, arrays, strings, numbers, booleans"
    );
}

/// `[path, value]` sets a value, `[path]` removes one.
fn edit(spec: &mut Value, path: &[Value], value: Option<Value>) {
    let (last, parents) = path.split_last().unwrap();
    let mut parent = spec;
    for key in parents {
        parent = match key {
            Value::String(key) => &mut parent[key.as_str()],
            key => &mut parent[key.as_u64().unwrap() as usize],
        };
    }
    match (parent, last, value) {
        (Value::Object(fields), Value::String(key), Some(value)) => {
            fields.insert(key.clone(), value);
        }
        (Value::Object(fields), Value::String(key), None) => {
            fields.shift_remove(key);
        }
        (Value::Array(items), index, Some(value)) => items[index.as_u64().unwrap() as usize] = value,
        (Value::Array(items), index, None) => {
            items.remove(index.as_u64().unwrap() as usize);
        }
        (parent, key, _) => panic!("no {key} in {parent}"),
    }
}

#[test]
fn answers_changed_specs_as_typescript_does() {
    orrery_vectors::load("protocol/agent_ui.edits").check(|case| {
        let input = json::parse(&case.input).unwrap();
        let mut spec = read(input["file"].as_str().unwrap());
        for change in input["edits"].as_array().unwrap() {
            edit(&mut spec, change[0].as_array().unwrap(), change.get(1).cloned());
        }
        json::normalize(&mut spec);
        let result = validate_ui_spec(&spec, mode(input["newerMinor"].as_str().unwrap()));
        Answer::Output(json::stringify(&said(&result)))
    });
}

#[test]
fn holds_text_to_the_same_rules() {
    orrery_vectors::load("protocol/agent_ui.text").check(|case| {
        let text = json::parse(&case.input).unwrap();
        let text = text.as_str().unwrap();
        let problem = |multiline| {
            ui_text_problem(text, multiline).map(|problem| match problem {
                crate::agent_ui_limits::UiTextProblem::ForbiddenCharacter => "forbidden-character",
                crate::agent_ui_limits::UiTextProblem::NotNfc => "not-nfc",
                crate::agent_ui_limits::UiTextProblem::Untrimmed => "untrimmed",
                crate::agent_ui_limits::UiTextProblem::TooManyLines => "too-many-lines",
            })
        };
        let inert = ui_inert_text(text);
        assert_eq!(ui_inert_text(&inert), inert);
        let answer = json!([problem(false), problem(true), inert, ui_inert_text_within(text, 12)]);
        Answer::Output(json::stringify(&answer))
    });
}

/// Numbers that say where to change something, the same on every run.
struct Random(u32);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        self.0 = self.0.wrapping_add(0x6d2b_79f5);
        let mut t = self.0;
        t = (t ^ (t >> 15)).wrapping_mul(t | 1);
        t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
        ((t ^ (t >> 14)) as usize) % end
    }

    fn pick<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        &from[self.below(from.len())]
    }
}

fn places(value: &Value, path: &mut Vec<Value>, found: &mut Vec<Vec<Value>>) {
    let mut visit = |key: Value, item: &Value| {
        path.push(key);
        found.push(path.clone());
        places(item, path, found);
        path.pop();
    };
    match value {
        Value::Array(items) => items
            .iter()
            .enumerate()
            .for_each(|(index, item)| visit(json!(index), item)),
        Value::Object(fields) => fields.iter().for_each(|(key, item)| visit(json!(key), item)),
        _ => {}
    }
}

fn at<'a>(value: &'a Value, path: &[Value]) -> &'a Value {
    path.iter().fold(value, |value, key| match key {
        Value::String(key) => &value[key.as_str()],
        key => &value[key.as_u64().unwrap() as usize],
    })
}

/// 2,000 changed specs a run, asked of the TypeScript while the test runs (`ORRERY_ORACLE=1`).
#[test]
fn agrees_with_typescript_on_made_up_specs() {
    let Some(mut oracle) = Oracle::start("protocol/agent_ui") else {
        return;
    };
    let mut random = Random(1965);
    let specs: Vec<Value> = [
        "valid/active-work.json",
        "valid/plan-board.json",
        "valid/trends-and-graphs.json",
    ]
    .into_iter()
    .chain(["valid/run-detail.json", "valid/advice-only.json", "valid/minimal.json"])
    .map(read)
    .collect();
    // Every value of every spec may stand in the place of any other.
    let parts: Vec<Value> = specs
        .iter()
        .flat_map(|spec| {
            let mut found = Vec::new();
            places(spec, &mut Vec::new(), &mut found);
            found
                .into_iter()
                .map(|path| at(spec, &path).clone())
                .collect::<Vec<_>>()
        })
        .chain([
            json!(null),
            json!(-1),
            json!(2.5),
            json!(1e300),
            json!(""),
            json!([]),
            json!({}),
            json!("$count"),
        ])
        .collect();
    for _ in 0..2_000 {
        let mut spec = random.pick(&specs).clone();
        for _ in 0..=random.below(3) {
            let mut found = Vec::new();
            places(&spec, &mut Vec::new(), &mut found);
            if found.is_empty() {
                break;
            }
            let path = random.pick(&found).clone();
            let value = (random.below(5) > 0).then(|| random.pick(&parts).clone());
            edit(&mut spec, &path, value);
        }
        json::normalize(&mut spec);
        oracle.check("live", &json::stringify(&spec), &both(&spec));
    }
}

#[test]
fn covers_every_component_kind_and_every_data_source_with_a_valid_fixture() {
    let manifest = read("manifest.json");
    let (mut kinds, mut sources, mut counted) = (Vec::new(), Vec::new(), Vec::new());
    for entry in manifest["valid"].as_array().unwrap() {
        let input = read(entry["file"].as_str().unwrap());
        let spec = valid(&input);
        // No defaults, no coercion: what is stored and digested is what was written.
        assert_eq!(json::to_value(&spec), input);
        for entry in ui_nodes(&spec.root) {
            kinds.push(entry.node.kind());
            if ui_node_drawn_rows(entry.node, &spec.data) > 0 {
                counted.push(entry.node.kind());
            }
        }
        sources.extend(spec.data.values().map(|binding| binding.source.clone()));
    }
    for component in UI_COMPONENTS {
        assert!(kinds.contains(&component.kind), "{}", component.kind);
        // Every kind that draws data has a count, so a new kind cannot draw outside the budget.
        assert_eq!(
            counted.contains(&component.kind),
            component.data.is_some(),
            "{}",
            component.kind
        );
    }
    for source in UI_DATA_SOURCES {
        assert!(sources.iter().any(|id| id == source.id), "{}", source.id);
    }
}

#[test]
fn measures_a_spec_on_its_canonical_json_in_bytes() {
    let at = canonical_json(&read("limits/bytes-at-limit.json"));
    let over = canonical_json(&read("limits/bytes-over.json"));
    assert!(at.len() as i64 <= UI_LIMITS.spec_bytes && at.len() as i64 > UI_LIMITS.spec_bytes - 1000);
    assert!(over.len() as i64 > UI_LIMITS.spec_bytes);
    // Key order and white space are not part of a spec.
    let value = json!({ "b": [1, { "d": null, "c": "x" }], "a": true });
    assert_eq!(canonical_json(&value), r#"{"a":true,"b":[1,{"c":"x","d":null}]}"#);
}

#[test]
fn answers_a_bounded_list_of_issues_and_says_how_many_it_left_out() {
    let mut noisy = read("valid/minimal.json");
    let children: Vec<Value> = (0..120)
        .map(|index| json!({ "id": format!("n{index}"), "kind": "note", "text": "x", "style": 1 }))
        .collect();
    noisy["root"] = json!({ "id": "root", "kind": "stack", "children": children });
    let issues = validate_ui_spec(&noisy, NewerMinor::Refuse).unwrap_err();
    assert_eq!(issues.len() as i64, UI_LIMITS.issues);
    let last = issues.last().unwrap();
    assert_eq!(last.code, UiSpecIssueCode::TooManyIssues);
    assert_eq!(last.message, "71 more issues were found; fix these first");
}

#[test]
fn never_accepts_a_placeholder_a_spec_wrote_itself() {
    for minor in [0, 1, 2] {
        let mut forged = read("valid/minimal.json");
        forged["spec"] = json!({ "major": 1, "minor": minor });
        forged["root"] = json!({ "id": "root", "kind": UI_PLACEHOLDER_KIND, "of": "table" });
        let issues = validate_ui_spec(&forged, NewerMinor::Placeholder).unwrap_err();
        let codes: Vec<UiSpecIssueCode> = issues.iter().map(|issue| issue.code).collect();
        assert_eq!(codes, [UiSpecIssueCode::UnknownKind]);
    }
}

#[test]
fn a_bindings_params_are_checked_again_when_it_is_read() {
    let runs = ui_data_source("runs.list").unwrap();
    let fit = |params: Value| {
        let params = params.as_object().unwrap().clone().into_iter().collect();
        ui_params_fit(runs, Some(&params))
    };
    assert!(ui_params_fit(runs, None));
    assert!(fit(
        json!({ "status": ["failed"], "roots": true, "createdWithin": "P1D" })
    ));
    assert!(!fit(json!({ "status": ["failed", "failed"] })));
    assert!(!fit(json!({ "text": "free" })));
    assert!(!ui_params_fit(ui_data_source("run.steps").unwrap(), None));
}

/// The deepest JSON a reader takes is refused without walking the stack.
#[test]
fn answers_very_deep_input_with_one_issue() {
    let deep = format!("{}{}", "[".repeat(400), "]".repeat(400));
    let issues = validate_ui_spec(&json::parse(&deep).unwrap(), NewerMinor::Refuse).unwrap_err();
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].code, UiSpecIssueCode::TooDeep);
}
