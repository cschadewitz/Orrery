//! What the read methods' protocol files compute, against TypeScript's answers
//! (rust/vectors/protocol/reads.rec.mjs).

use orrery_protocol::generated::workflow_drafts::DraftGraphStep;
use orrery_protocol::{
    CONFIG_PRESENTATION, ConfigFieldShape, RunsListPlace, agent_kind_of, compare_runs_list_order,
    config_presentation_for, draft_graph_key, is_after_runs_list_cursor, is_text_media_type,
    needs_own_config_presentation, parse_runs_list_cursor, with_config_presentation,
};
use orrery_vectors::{Answer, load};
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    created_at: String,
    id: String,
}

impl Row {
    fn place(&self) -> RunsListPlace<'_> {
        RunsListPlace {
            created_at: &self.created_at,
            id: &self.id,
        }
    }
}

#[test]
fn text_media_types() {
    load("protocol/reads.text-media").check(|case| Answer::json(&is_text_media_type(&case.input::<String>())));
}

#[test]
fn agent_kinds() {
    load("protocol/reads.agent-kind").check(|case| {
        let input: Vec<serde_json::Value> = case.input();
        let args: Vec<String> = input
            .get(2)
            .map(|args| serde_json::from_value(args.clone()).unwrap())
            .unwrap_or_default();
        Answer::json(&agent_kind_of(
            input[0].as_str().unwrap(),
            input[1].as_str().unwrap(),
            &args,
        ))
    });
}

#[test]
fn runs_list_order_and_cursor() {
    load("protocol/reads.runs-cursor").check(|case| {
        let cursor: String = case.input();
        Answer::json(&parse_runs_list_cursor(&cursor).map(|at| json!({ "createdAt": at.created_at, "id": at.id })))
    });
    load("protocol/reads.runs-order").check(|case| {
        let (a, b): (Row, Row) = case.input();
        Answer::json(&(compare_runs_list_order(a.place(), b.place()) as i8))
    });
    load("protocol/reads.runs-after").check(|case| {
        let (row, cursor): (Row, String) = case.input();
        Answer::json(&is_after_runs_list_cursor(row.place(), &cursor))
    });
}

#[test]
fn draft_graph_keys() {
    load("protocol/reads.graph-key").check(|case| Answer::json(&draft_graph_key(&case.input::<Vec<DraftGraphStep>>())));
}

#[test]
fn config_presentation() {
    let cases = load("protocol/reads.presentation");
    assert_eq!(
        cases.cases().len(),
        CONFIG_PRESENTATION.len() + 14,
        "a key was added to config-presentation.ts"
    );
    cases.check(|case| {
        let spelling: String = case.input();
        let mut answer = serde_json::Map::new();
        if let Some(found) = config_presentation_for(&spelling) {
            answer.insert("presentation".into(), serde_json::to_value(found.wire()).unwrap());
        }
        answer.insert("needsOwn".into(), needs_own_config_presentation(&spelling).into());
        Answer::json(&answer)
    });
    // The daemon's field order is the schema's; TypeScript puts `presentation` last.
    load("protocol/reads.with-presentation")
        .check_values(|case| Answer::json(&with_config_presentation(case.input::<ConfigFieldShape>())));
}
