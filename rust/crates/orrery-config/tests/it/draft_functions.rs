//! The functions a workflow draft is made of.

use orrery_base::{Json, Result, json};
use orrery_config::workflow_drafts::findings::{locate, validate_draft};
use orrery_config::workflow_drafts::operations::apply_operations;
use orrery_config::workflow_drafts::references::{rewrite_refs, workflow_refs};
use orrery_config::workflow_drafts::target::{
    CreateTarget, WORKFLOW_KIND, blank_workflow, copy_workflow, covered_by, create_target, next_workflow_version,
    template_create_target, workflow_text,
};
use orrery_core::workflow::parse_workflow;
use orrery_js::json::{stringify, to_value};
use orrery_protocol::{DraftLayout, DraftOperation};
use orrery_schema::Segment;
use orrery_vectors::{Answer, load};
use orrery_yaml::Key;
use serde::{Deserialize, Serialize};

use crate::workspace::{failure, validation_context};

fn answer<T: Serialize>(result: Result<T>) -> Answer {
    match result {
        Ok(value) => Answer::Output(stringify(&value)),
        Err(error) => {
            let told = failure(&error);
            Answer::error(told["code"].as_str(), error.message(), None)
        }
    }
}

#[test]
fn edits_leave_the_yaml_the_typescript_leaves() {
    #[derive(Deserialize)]
    struct Edit {
        text: String,
        layout: DraftLayout,
        ops: Vec<DraftOperation>,
    }
    load("config/draft-functions.apply").check(|case| {
        let Edit { text, layout, ops } = case.input();
        answer(apply_operations(&text, &layout, &ops, "w"))
    });
}

#[test]
fn drafts_are_told_the_same_findings() {
    #[derive(Deserialize)]
    struct Draft {
        text: String,
        context: Json,
    }
    load("config/draft-functions.validate").check(|case| {
        let Draft { text, context } = case.input();
        let context = validation_context(&context).expect("a generation");
        answer(validate_draft(&text, "ai-sdlc", &context))
    });
}

#[test]
fn issues_are_placed_on_the_graph() {
    load("config/draft-functions.locate").check_values(|case| {
        let tokens: Vec<Json> = case.input();
        let tokens: Vec<Segment> = tokens
            .iter()
            .map(|token| match token.as_u64() {
                Some(index) => Segment::Index(index as usize),
                None => Segment::Key(token.as_str().expect("a key").to_owned()),
            })
            .collect();
        let place = locate(&tokens);
        let mut out = json!({ "graph": to_value(&place.graph) });
        if let Some(node) = place.node {
            out["node"] = node.into();
        }
        if let Some(edge) = place.edge {
            out["edge"] = edge.into();
        }
        Answer::Output(stringify(&out))
    });
}

#[test]
fn references_are_found_and_rewritten() {
    load("config/draft-functions.refs").check_values(|case| {
        let workflow = parse_workflow(&case.input::<String>(), "caller.yaml").expect("a workflow");
        let refs = workflow_refs(&workflow, "old");
        let edits = refs.edits.iter().map(|edit| {
            let path = edit.path.iter().map(|key| match key {
                Key::String(name) => Json::from(name.as_str()),
                Key::Number(index) => Json::from(*index as i64),
            });
            let mut out = json!({ "node": edit.node, "path": path.collect::<Json>() });
            if let Some(quote) = edit.quote {
                out["quote"] = quote.to_string().into();
            }
            out
        });
        Answer::Output(stringify(&json!({
            "uses": refs.uses,
            "dynamic": refs.dynamic,
            "edits": edits.collect::<Json>(),
        })))
    });
    load("config/draft-functions.rewrite")
        .check(|case| answer(rewrite_refs(&case.input::<String>(), "old", "fresh", "caller.yaml")));
}

#[test]
fn a_new_file_goes_where_a_pattern_takes_it() {
    #[derive(Deserialize)]
    struct Path {
        patterns: Vec<String>,
        path: String,
    }
    load("config/draft-functions.covered").check(|case| {
        let Path { patterns, path } = case.input();
        answer(covered_by(&patterns, &path, "/c"))
    });
    load("config/draft-functions.target").check_values(|case| {
        let patterns: Vec<String> = case.input();
        let told = |target: Result<CreateTarget>| match target.expect("a target") {
            Err(reason) => json!({ "reason": reason }),
            Ok(target) => to_value(&target),
        };
        Answer::Output(stringify(&json!({
            "workflow": told(create_target(&patterns, "/c", WORKFLOW_KIND)),
            "template": told(template_create_target(&patterns, "/c")),
        })))
    });
}

#[test]
fn a_new_workflow_is_the_same_text() {
    #[derive(Deserialize)]
    struct Blank {
        id: String,
        name: String,
        agent: Option<String>,
    }
    #[derive(Deserialize)]
    struct Copy {
        text: String,
        id: String,
        name: String,
    }
    load("config/draft-functions.version").check(|case| Answer::json(&next_workflow_version(&case.input::<String>())));
    load("config/draft-functions.blank").check(|case| {
        let Blank { id, name, agent } = case.input();
        Answer::json(&blank_workflow(&id, &name, agent.as_deref()))
    });
    load("config/draft-functions.copy").check(|case| {
        let Copy { text, id, name } = case.input();
        answer(copy_workflow(&text, &id, &name))
    });
    load("config/draft-functions.saved").check(|case| {
        let Copy { text, id, name } = case.input();
        answer(workflow_text(
            &parse_workflow(&text, "<inline>").expect("a workflow"),
            &id,
            &name,
        ))
    });
}
