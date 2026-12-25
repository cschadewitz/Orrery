//! The cases of packages/engine/test/launch-selection-validation.test.ts that `start.rs` does not
//! have: a selection is checked without side effects, against the registries of the generation.

use std::rc::Rc;

use orrery_admission::program::submission_request;
use orrery_base::{Clock as _, FakeClock, json};
use orrery_core::template::{TemplateRegistry, parse_prompt_template};
use orrery_js::json::to_value;
use orrery_model::{RunOverrides, SubmissionCommand};
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _, StartRunOptions};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::{Engine, plain, starting};

#[test]
fn accepts_supported_selections_and_preserves_base_fallback_for_a_missing_pack_variant() {
    local(async {
        let mut templates = TemplateRegistry::default();
        for source in [
            "---\nid: review\n---\nBase",
            "---\nid: strict/review\n---\nStrict",
            "---\nid: other\n---\nOther base",
        ] {
            templates.register(parse_prompt_template(source, None).unwrap());
        }
        let templates = Rc::new(templates);
        let engine = Engine::with([plain("flow", "1")], |options| options.templates = templates.clone());
        let options = StartRunOptions {
            overrides: Some(RunOverrides {
                item_workflow: Some("flow".to_owned()),
                template_pack: Some("strict".to_owned()),
                ..RunOverrides::default()
            }),
            ..starting("flow", json!({}))
        };
        assert!(engine.orchestrator.validate_start_run(&options, None).await.is_ok());
        assert_eq!(templates.get_in_pack("other", Some("strict")).unwrap().id, "other");
        assert_eq!(engine.orchestrator.list_runs().await.unwrap(), Vec::<String>::new());
    });
}

#[test]
fn shares_the_exact_defaulted_request_input_descriptor_between_preflight_and_admission() {
    let clock = FakeClock::new();
    let command = SubmissionCommand::new("Task".to_owned(), "Instructions".to_owned());
    let request = submission_request(&command, &clock, Some("fixture-request".to_owned()));
    assert_eq!(
        to_value(&request),
        json!({
            "id": "fixture-request",
            "title": "Task",
            "body": "Instructions",
            "source": { "kind": "manual" },
            "labels": [],
            "status": "decomposing",
            "createdAt": clock.iso_now(),
            "updatedAt": clock.iso_now(),
        })
    );
}
