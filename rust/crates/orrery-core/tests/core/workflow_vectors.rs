//! Workflow files against what the TypeScript makes of them (rust/vectors/core/workflow.rec.mjs).

use std::collections::HashMap;
use std::rc::Rc;

use orrery_base::{ErrorCode, JsonObject, OrreryError};
use orrery_core::workflow::{
    ValidationContext, inline_workflow_definition, parse_workflow, parse_workflow_document, to_mermaid,
    validate_workflow, workflow_revision,
};
use orrery_js::json;
use orrery_model::workflow_inputs::validate_workflow_inputs;
use orrery_model::{AgentSelector, WORKFLOW_DEFINITION_SCHEMA, WorkflowDefinition};
use orrery_schema::Parse as _;
use orrery_vectors::Answer;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::expr_vectors::refusal;
use crate::support::repo_file;

/// A file and what to change in it.
#[derive(Deserialize)]
struct From {
    file: String,
    /// A path, and the value to put there. Without one, what is there goes.
    #[serde(default)]
    edits: Vec<Vec<Value>>,
}

#[derive(Default)]
struct Files(HashMap<String, Value>);

impl Files {
    fn definition(&mut self, from: &From) -> Result<WorkflowDefinition, OrreryError> {
        let file = &from.file;
        let document = self.0.entry(file.clone());
        let document = document.or_insert_with(|| parse_workflow_document(&repo_file(file), file).unwrap());
        let mut document = document.clone();
        for edit in &from.edits {
            apply(&mut document, edit[0].as_array().unwrap(), edit.get(1));
        }
        WORKFLOW_DEFINITION_SCHEMA.read(&document).map_err(|error| {
            let issues = error.issues.iter().map(|issue| {
                let path: Vec<String> = issue.path.iter().map(ToString::to_string).collect();
                json!({ "path": path.join("."), "message": issue.message })
            });
            OrreryError::new(ErrorCode::WorkflowInvalid, "refused")
                .with_details(json!({ "issues": issues.collect::<Vec<_>>() }))
        })
    }
}

/// `edited` of the recorder.
fn apply(document: &mut Value, path: &[Value], value: Option<&Value>) {
    let (last, above) = path.split_last().unwrap();
    let mut at = document;
    for key in above {
        let below = match (at, key) {
            (Value::Array(items), Value::Number(index)) => items.get_mut(index.as_u64().unwrap() as usize),
            (Value::Object(fields), key) => fields.get_mut(key.as_str().unwrap_or(&key.to_string())),
            _ => None,
        };
        match below {
            Some(below) => at = below,
            None => return,
        }
    }
    match (at, value) {
        (Value::Array(items), value) => {
            let index = last.as_u64().unwrap() as usize;
            match value {
                Some(value) if index < items.len() => items[index] = value.clone(),
                Some(value) => items.push(value.clone()),
                None if index < items.len() => {
                    items.remove(index);
                }
                None => {}
            }
        }
        (Value::Object(fields), value) => {
            let key = last.as_str().map_or_else(|| last.to_string(), str::to_owned);
            match value {
                Some(value) => {
                    fields.insert(key, value.clone());
                    json::order_index_keys(fields);
                }
                None => {
                    fields.shift_remove(&key);
                }
            }
        }
        _ => {}
    }
}

#[derive(Deserialize)]
struct Known {
    workflows: Vec<String>,
    templates: Vec<String>,
    agents: Vec<String>,
}

fn context(known: Option<Known>) -> ValidationContext<'static> {
    let Some(Known {
        workflows,
        templates,
        agents,
    }) = known
    else {
        return ValidationContext::default();
    };
    let has = |names: Vec<String>| move |name: &str| names.iter().any(|known| known == name);
    let has_agent = has(agents);
    ValidationContext {
        has_workflow: Some(Rc::new(has(workflows))),
        has_template: Some(Rc::new(has(templates))),
        has_agent: Some(Rc::new(move |agent| {
            has_agent(match agent {
                AgentSelector::String(id) => id,
                AgentSelector::Id(agent) => &agent.id,
                AgentSelector::Role(agent) => &agent.role,
            })
        })),
        ..ValidationContext::default()
    }
}

#[test]
fn finds_in_a_workflow_what_typescript_finds() {
    #[derive(Deserialize)]
    struct Input {
        #[serde(flatten)]
        from: From,
        known: Option<Known>,
    }
    let mut files = Files::default();
    orrery_vectors::load("core/workflow.check").check(|case| {
        let Input { from, known } = case.input();
        let definition = match files.definition(&from) {
            Ok(definition) => definition,
            Err(error) => return refusal(&error),
        };
        let result = validate_workflow(&definition, &context(known));
        Answer::json(&json!({
            "revision": workflow_revision(&definition),
            "ok": result.ok,
            "errors": result.errors,
            "warnings": result.warnings,
        }))
    });
}

#[test]
fn draws_a_workflow_as_typescript_does() {
    #[derive(Deserialize)]
    struct Input {
        #[serde(flatten)]
        from: From,
        title: Option<String>,
    }
    let mut files = Files::default();
    orrery_vectors::load("core/workflow.mermaid").check(|case| {
        let Input { from, title } = case.input();
        let definition = files.definition(&from).unwrap();
        Answer::json(&to_mermaid(&definition, title.as_deref()))
    });
}

#[test]
fn takes_a_graph_out_of_its_workflow_as_typescript_does() {
    #[derive(Deserialize)]
    struct Input {
        #[serde(flatten)]
        from: From,
        id: String,
    }
    let mut files = Files::default();
    // By value: a definition's keys come in the order of its type here.
    orrery_vectors::load("core/workflow.inline").check_values(|case| {
        let Input { from, id } = case.input();
        let definition = files.definition(&from).unwrap();
        match inline_workflow_definition(&definition, &id) {
            Ok(inline) => Answer::json(&json!({
                "definition": json::to_value(&inline),
                "revision": workflow_revision(&inline),
            })),
            Err(error) => refusal(&error),
        }
    });
}

#[test]
fn reads_or_refuses_a_text_as_typescript_does() {
    #[derive(Deserialize)]
    struct Input {
        text: String,
        source: Option<String>,
    }
    orrery_vectors::load("core/workflow.text").check(|case| {
        let Input { text, source } = case.input();
        match parse_workflow(&text, source.as_deref().unwrap_or("<inline>")) {
            Ok(definition) => Answer::json(&definition.id),
            Err(error) => refusal(&error),
        }
    });
}

#[test]
fn checks_launch_inputs_as_typescript_does() {
    #[derive(Deserialize)]
    struct Input {
        vars: Value,
        schema: Value,
        supplied: JsonObject,
    }
    orrery_vectors::load("core/workflow.inputs").check(|case| {
        let Input { vars, schema, supplied } = case.input();
        let definition = WorkflowDefinition::parse(&json!({
            "id": "a",
            "name": "a",
            "start": "s",
            "nodes": { "s": { "type": "start" } },
            "vars": vars,
            "inputSchema": schema,
        }));
        let definition = match definition {
            Ok(definition) => definition,
            Err(error) => return refusal(&error.into()),
        };
        let result = validate_workflow_inputs(&definition.vars, definition.input_schema.as_ref(), &supplied);
        Answer::json(&json!({ "validation": result.validation, "vars": result.vars }))
    });
}

/// Where the TypeScript's own schema throws a `TypeError` or a `SyntaxError`: a check of the whole file
/// meets a part that is not what it says.
#[test]
fn refuses_in_words_what_breaks_the_typescript() {
    let mut files = Files::default();
    let mut messages = |path: Value, value: Value| {
        let from = From {
            file: "rust/vectors/core/workflow-every.yaml".to_owned(),
            edits: vec![vec![path, value]],
        };
        let error = files.definition(&from).unwrap_err();
        let issues = error.details().unwrap()["issues"].as_array().unwrap().clone();
        issues
            .iter()
            .map(|issue| issue["path"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        messages(json!(["nodes", "every", "body"]), json!("x")),
        ["nodes.every.type"]
    );
    assert_eq!(
        messages(json!(["nodes", "loop", "body", "graph", "nodes", "work"]), json!(null)),
        ["nodes.loop.type"]
    );
    assert_eq!(
        messages(
            json!(["inputSchema", "fields", "count"]),
            json!({ "type": "string", "pattern": "(", "default": "a" })
        ),
        ["inputSchema.fields.count.pattern", "inputSchema.fields.count.default"]
    );
}
