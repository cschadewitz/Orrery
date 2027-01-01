//! Every rule that validation has for a workflow draft, with the agents, secrets and capabilities of a real
//! registry (rust/vectors/config/draft-rules.rec.mjs).

use std::collections::BTreeSet;

use orrery_base::Json;
use orrery_config::workflow_drafts::findings::validate_draft;
use orrery_js::json::{self as js, stringify, to_value};
use orrery_protocol::DraftIssue;
use orrery_testkit::TempWorkspace;
use orrery_vectors::{Answer, load, recorded_here};
use pretty_assertions::assert_eq;
use serde::Deserialize;

use crate::workspace::{self, validation_context_in};

/// The active generation, and the folder that its skills are in.
struct Generation {
    context: Json,
    dir: TempWorkspace,
}

impl Generation {
    fn new() -> Self {
        let given: Json = load("config/draft-rules.given").cases()[0].answer.output();
        let dir = TempWorkspace::new();
        for (path, text) in given["skills"].as_object().unwrap() {
            dir.write(path, text.as_str().unwrap());
        }
        Generation {
            context: given["context"].clone(),
            dir,
        }
    }

    fn findings(&self, text: &str) -> Vec<DraftIssue> {
        let context = validation_context_in(&self.context, self.dir.path().to_str().unwrap()).unwrap();
        validate_draft(text, "ai-sdlc", &context).unwrap()
    }
}

#[test]
fn a_draft_with_one_thing_wrong_is_told_of_it_until_it_is_published() {
    if !recorded_here("config/draft-rules") {
        return;
    }
    load("config/draft-rules.drafts").check_values(workspace::answer);
}

#[test]
fn steps_that_select_capabilities_are_told_the_same_findings() {
    let generation = Generation::new();
    let dir = generation.dir.path().to_str().unwrap();
    load("config/draft-rules.selections").check_values(|case| {
        // JSON is YAML too.
        let found = stringify(&to_value(&generation.findings(&case.input)));
        Answer::Output(found.replace(dir, "<dir>"))
    });
}

/// The renderer's test opens these rows in the real editor, presses each and looks where it lands: they have to
/// be what this daemon tells the editor. When the TypeScript's table changes, this reads the changed rows.
#[test]
fn the_renderers_rows_are_what_this_daemon_answers() {
    #[derive(Deserialize)]
    struct Row {
        rule: String,
        document: Json,
        issue: Json,
    }
    let file = orrery_vectors::directory().join("../../packages/app/renderer/test/fixtures/validation-rules.json");
    let rows = js::parse(&std::fs::read_to_string(file).unwrap()).unwrap();
    let rows: Vec<Row> = js::from_value(rows).unwrap();
    let generation = Generation::new();
    for Row { rule, document, issue } in &rows {
        let found = generation.findings(&stringify(document));
        assert_eq!(to_value(&found), Json::from_iter([issue.clone()]), "{rule}");
    }
    // The recorded drafts are of the same table.
    let drafts = load("config/draft-rules.drafts");
    let recorded: BTreeSet<&str> = drafts.cases().iter().map(|case| case.name.as_str()).collect();
    assert!(rows.iter().all(|row| recorded.contains(row.rule.as_str())));
    assert!(!rows.is_empty());
}
