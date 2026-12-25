//! An agent node's `vars` honour the documented "=" expression prefix, in the prompt and in deliverable
//! paths, as `set` and `subworkflow` vars do (#14). From packages/engine/test/agent-vars.e2e.test.ts.

use orrery_base::json;
use orrery_testkit::{ScriptedAgent, local};

use crate::harness::{Harness, only_workflow};
use crate::sessions::assert_completed;
use crate::support::starting;

const WORKFLOW: &str = r#"
id: agent-vars
name: Agent vars expressions
version: "1"
vars: { workItem: { slug: "login-form" } }
start: start
nodes:
  start: { type: start }
  build:
    type: agent
    agent: { role: builder }
    prompt: "Work on {{ vars.slug }} (literal {{ vars.label }}, upper {{ vars.shout }})."
    vars:
      slug: "=vars.workItem.slug"
      label: "plain-text"
      shout: "=upper(vars.workItem.slug)"
    produces:
      - { kind: note, path: ".orrery/{{ vars.slug }}/note.md" }
  done: { type: end, outcome: success }
edges:
  - { from: start, to: build }
  - { from: build, to: done }
"#;

#[test]
fn an_expression_in_vars_is_evaluated_before_the_prompt_and_the_paths_are_rendered() {
    local(async {
        let playbook = json!({ "kinds": { "note": [{ "data": { "status": "done" }, "body": "noted" }] } });
        let h = Harness::with(ScriptedAgent::new(playbook), only_workflow(WORKFLOW));

        let state = h.start_and_run(starting("agent-vars", json!({}))).await;
        assert_completed(&state);

        let prompts = h.prompts();
        let prompt = prompts.iter().find(|prompt| prompt.contains("Work on")).unwrap();
        assert!(
            prompt.contains("Work on login-form (literal plain-text, upper LOGIN-FORM)."),
            "{prompt}"
        );
        assert!(!prompt.contains("=vars.workItem.slug"), "{prompt}");

        let note = state
            .artifacts
            .values()
            .find(|artifact| artifact.kind == "note")
            .unwrap();
        let path = note.path.as_deref().unwrap().replace('\\', "/");
        let attempt = format!(
            ".orrery/login-form/.orrery-attempts/{}/{}/note.md",
            state.run.id,
            note.produced_by.step_run_id.as_deref().unwrap()
        );
        assert!(path.contains(&attempt), "{path}");
    });
}

#[test]
fn an_expression_that_comes_to_nothing_hides_the_runs_var_of_its_name() {
    local(async {
        let playbook = json!({ "kinds": { "note": [{ "data": { "status": "done" }, "body": "noted" }] } });
        let source = WORKFLOW
            .replace("login-form\" } }", "login-form\" }, shout: old }")
            .replace("\"=upper(vars.workItem.slug)\"", "\"=vars.workItem.nothing\"");
        let h = Harness::with(ScriptedAgent::new(playbook), only_workflow(&source));
        assert_completed(&h.start_and_run(starting("agent-vars", json!({}))).await);
        let prompts = h.prompts();
        let prompt = prompts.iter().find(|prompt| prompt.contains("Work on")).unwrap();
        assert!(prompt.contains("(literal plain-text, upper )."), "{prompt}");
    });
}
