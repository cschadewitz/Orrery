//! An agent node's `vars` honour the documented "=" expression prefix, in the prompt and in deliverable
//! paths, as `set` and `subworkflow` vars do (#14). From packages/engine/test/agent-vars.e2e.test.ts.

use std::rc::Rc;

use orrery_base::json;
use orrery_js::json::to_value;
use orrery_run::model::WorkflowRegistry;
use orrery_testkit::{ScriptedAgent, local};

use crate::harness::{Harness, only_workflow};
use crate::sessions::assert_completed;
use crate::support::{starting, workflow};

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

/// A Rust test of what TypeScript does with `undefined`, which JSON does not have: `undefined-vars` of
/// rust/conformance/compare runs the same on both daemons.
const UNDEFINED: &str = r#"
id: undefined-vars
name: Vars that come to undefined
version: "1"
vars: { gone: "still here", topic: "the run's" }
start: start
nodes:
  start: { type: start }
  clear: { type: set, vars: { gone: "=vars.absent" } }
  after: { type: set, vars: { seen: "=vars.gone == null ? 'nothing' : vars.gone" } }
  build:
    type: agent
    agent: { role: builder }
    prompt: "Work on [{{#if vars.topic}}{{ vars.topic }}{{else}}nothing{{/if}}]."
    vars: { topic: "=vars.absent" }
    produces:
      - { kind: note, path: ".orrery/note.md" }
  own: { type: subworkflow, workflow: own-topic, vars: { topic: "=vars.absent" } }
  declared: { type: subworkflow, workflow: declared-topic, vars: { topic: "=vars.absent" } }
  inherits: { type: subworkflow, workflow: own-topic }
  done: { type: end, outcome: success }
edges:
  - { from: start, to: clear }
  - { from: clear, to: after }
  - { from: after, to: build }
  - { from: build, to: own }
  - { from: own, to: declared }
  - { from: declared, to: inherits }
  - { from: inherits, to: done }
"#;

const TOPIC: &str = r#"
start: start
nodes:
  start: { type: start }
  note: { type: set, vars: { saw: "=vars.topic == null ? 'nothing' : vars.topic" } }
  done: { type: end, outcome: success }
edges:
  - { from: start, to: note }
  - { from: note, to: done }
"#;

#[test]
fn a_var_that_comes_to_undefined_hides_the_runs_own_and_a_childs_but_not_a_declared_default() {
    local(async {
        let playbook = json!({ "kinds": { "note": [{ "data": { "status": "done" }, "body": "noted" }] } });
        let own = format!("id: own-topic\nname: own\nversion: \"1\"\nvars: {{ topic: \"the child's\" }}{TOPIC}");
        let schema = r#"{ fields: { topic: { type: string, default: "the declared" } } }"#;
        let declared = format!("id: declared-topic\nname: declared\nversion: \"1\"\ninputSchema: {schema}{TOPIC}");
        let mut workflows = WorkflowRegistry::default();
        for source in [UNDEFINED, &own, &declared] {
            workflows.register(workflow(source));
        }
        let h = Harness::with(ScriptedAgent::new(playbook), |options| {
            options.workflows = Rc::new(workflows);
        });

        let state = h.start_and_run(starting("undefined-vars", json!({}))).await;
        assert_completed(&state);

        assert_eq!(state.run.vars["seen"], "nothing");
        assert!(!state.run.vars.contains_key("gone"));
        assert!(h.prompts().iter().any(|prompt| prompt.contains("Work on [nothing].")));
        let saw = |node: &str| {
            let step = state.steps.values().find(|step| step.node_id == node).unwrap();
            to_value(&step.result.as_ref().unwrap().data)["childVars"]["saw"].clone()
        };
        assert_eq!(saw("own"), "nothing");
        assert_eq!(saw("declared"), "the declared");
        assert_eq!(saw("inherits"), "the run's");
    });
}
