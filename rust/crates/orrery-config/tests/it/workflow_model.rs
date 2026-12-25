//! What a client is shown of a workflow, against the TypeScript's answers
//! (rust/vectors/config/workflow-views.rec.mjs).

use orrery_base::Json;
use orrery_config::workflow_model::{node_fields, workflow_summary_view, workflow_view};
use orrery_core::workflow::{inline_workflow_definition, parse_workflow};
use orrery_js::json as js;
use orrery_model::WorkflowDefinition;
use orrery_model::features::only_features;
use orrery_vectors::{Answer, Case, load};
use pretty_assertions::assert_eq;

/// The case's input, and its workflow.
fn definition(case: &Case) -> (Json, WorkflowDefinition) {
    let input = js::parse(&case.input).unwrap();
    let parsed = if let Some(file) = input["file"].as_str() {
        let path = orrery_vectors::directory().join("../..").join(file);
        parse_workflow(&std::fs::read_to_string(path).unwrap(), file)
    } else if let Some(text) = input["text"].as_str() {
        // Hooks are behind a flag, and only these have any.
        let _hooks = only_features(&["hooks"]);
        parse_workflow(text, "<inline>")
    } else {
        parse_workflow(&js::stringify(&input["definition"]), "w.json")
    };
    let def = parsed.unwrap_or_else(|error| panic!("{}: {error:?}", case.name));
    let def = match input["inline"].as_str() {
        Some(id) => inline_workflow_definition(&def, id).unwrap(),
        None => def,
    };
    (input, def)
}

/// Changes the fields of an object, and puts them in the order of their names: a typed object may write
/// its fields in another order than the TypeScript does. What is keyed by data keeps its order.
fn typed(value: &mut Json, change: impl Fn(&str, &mut Json)) {
    let Json::Object(fields) = value else { return };
    for (name, field) in fields.iter_mut() {
        change(name, field);
    }
    fields.sort_keys();
}

fn each(value: &mut Json, change: impl Fn(&mut Json)) {
    match value {
        Json::Array(items) => items.iter_mut().for_each(change),
        Json::Object(entries) => entries.values_mut().for_each(change),
        _ => {}
    }
}

fn typed_throughout(value: &mut Json) {
    each(value, typed_throughout);
    typed(value, |_, _| {});
}

fn declaration(value: &mut Json) {
    typed(value, |name, field| match name {
        "items" => declaration(field),
        "properties" => each(field, declaration),
        _ => {}
    });
}

fn node(value: &mut Json) {
    let custom = value["type"].as_str().unwrap().starts_with("custom:");
    typed(value, |name, field| match (name, field) {
        // The folded fields come in the order the TypeScript folds them in, and a plugin's in its own.
        ("fields", Json::Object(fields)) if !custom => {
            for (_, field) in fields.iter_mut().filter(|(name, _)| *name != "vars") {
                typed_throughout(field);
            }
        }
        ("nested", field) => each(field, view),
        _ => {}
    });
}

fn view(value: &mut Json) {
    typed(value, |name, field| match name {
        "nodes" => each(field, node),
        "edges" => each(field, typed_throughout),
        "inputSchema" => typed(field, |name, field| {
            if name == "fields" {
                each(field, declaration);
            }
        }),
        _ => {}
    });
}

fn settled(text: &str, order: impl Fn(&mut Json)) -> String {
    let mut value = js::parse(text).unwrap();
    order(&mut value);
    js::stringify_indent(&value, 1)
}

/// The case answers `ours`, with every key of data in the same place.
fn check(case: &Case, ours: &str, order: impl Fn(&mut Json)) {
    let Answer::Output(theirs) = &case.answer else {
        panic!("{}: the TypeScript refused it", case.name)
    };
    assert_eq!(settled(theirs, &order), settled(ours, &order), "{}", case.name);
}

#[test]
fn a_workflow_is_shown_as_typescript_shows_it() {
    for case in load("config/workflow-views.view").cases() {
        let (input, def) = definition(case);
        let versions = match input.get("versions") {
            Some(versions) => js::from_value(versions.clone()).unwrap(),
            None => vec![def.version.clone()],
        };
        let shown = workflow_view(&def, &versions, input["pinned"].as_bool().unwrap_or(false));
        check(case, &js::stringify(&shown), view);
    }
}

#[test]
fn a_workflows_row_is_the_one_typescript_lists() {
    for case in load("config/workflow-views.summary").cases() {
        let row = workflow_summary_view(&definition(case).1);
        check(case, &js::stringify(&row), typed_throughout);
    }
}

/// The case called `name`.
fn named(name: &str) -> WorkflowDefinition {
    let cases = load("config/workflow-views.view");
    let case = cases.cases().iter().find(|case| case.name == name).unwrap();
    definition(case).1
}

/// #1947: neither the app nor a daemon that delegates a step here is ever given a hook definition.
#[test]
fn a_view_carries_no_hook_definition() {
    const CANARY: &str = "node-hook-canary-3b9e";
    let def = named("hooked");
    // The definition does hold them: the view is what leaves them out.
    assert!(js::stringify(&def).contains(CANARY));
    assert_eq!(
        js::stringify(&node_fields(&def.nodes["plugin"])),
        r#"{"phase":"build"}"#
    );
    let view = js::stringify(&workflow_view(&def, std::slice::from_ref(&def.version), false));
    let row = js::stringify(&workflow_summary_view(&def));
    for hidden in [CANARY, "wf-hook", "custom-hook", "agent-hook", "\"hooks\""] {
        assert!(!view.contains(hidden) && !row.contains(hidden), "{hidden}");
    }
}

/// #330: no default, choice or var of an input that is declared sensitive, at any depth. The view is made
/// from a copy, so the definition a run starts on still has them.
#[test]
fn a_view_carries_no_value_of_a_sensitive_input() {
    for (name, hidden) in [
        ("typed", "secret"),
        ("descendants", "SECRET"),
        ("declared", "canary-value"),
    ] {
        let def = named(name);
        let before = js::stringify(&def);
        let view = workflow_view(&def, &[], false);
        assert!(
            before.contains(hidden) && !js::stringify(&view).contains(hidden),
            "{name}"
        );
        assert!(!format!("{view:?}").contains(hidden), "{name}");
        assert_eq!(js::stringify(&def), before);
    }
}

/// A viewer that has a node's nested graph, and one that asks for the graph by its id, draw the same thing.
#[test]
fn a_nested_graph_is_the_one_its_own_id_names() {
    let mut met = 0;
    for name in ["workflows/program.yaml", "rust/vectors/core/workflow-every.yaml"] {
        let def = named(name);
        let mut waiting = workflow_view(&def, &[], false).nodes;
        while let Some(node) = waiting.pop() {
            for nested in node.nested.unwrap_or_default() {
                let asked = workflow_view(&inline_workflow_definition(&def, &nested.id).unwrap(), &[], false);
                assert_eq!(asked.nodes, nested.nodes);
                assert_eq!((asked.edges, asked.start), (nested.edges, nested.start));
                // It has its parent's version, and no list of its own.
                assert_eq!((asked.version, &nested.version), (nested.version.clone(), &def.version));
                assert_eq!((nested.versions, nested.pinned), (None, None));
                met += 1;
                waiting.extend(nested.nodes);
            }
        }
    }
    assert_eq!(met, 3);
}
