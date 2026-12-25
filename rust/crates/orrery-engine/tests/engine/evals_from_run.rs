//! The public log of a run holds what an eval case is made from (#2470), and no protected value. From
//! packages/engine/test/evals-from-run-2470.test.ts. The daemon never makes the case itself, so there is
//! no `evalCaseFromRun` here: this checks each thing that it reads from the log.

use std::collections::BTreeMap;
use std::rc::Rc;

use orrery_base::json;
use orrery_core::events::reduce_run;
use orrery_js::json::{stringify, to_value};
use orrery_model::workflow_inputs::sensitive_input_names;
use orrery_model::{OrreryEventPayload, RunOutcome, RunStatus};
use orrery_run::human_input::PausingHumanInput;
use orrery_run::orchestrator::Orchestrator as _;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::{Engine, starting, workflow};

const TOKEN: &str = "protected-token-2470";
const GREET: &str = r#"
id: greet
name: Greet
version: "1"
inputSchema:
  fields:
    name: { type: string, required: true }
    header: { type: string }
    token: { type: string, sensitive: true }
start: s
nodes:
  s: { type: start }
  e: { type: end, outcome: failure }
edges: [{ from: s, to: e }]
"#;

#[test]
fn the_log_a_case_is_made_from_names_the_protected_inputs_and_holds_none_of_their_values() {
    local(async {
        let definition = workflow(GREET);
        let engine = Engine::with([definition.clone()], |options| {
            options.human_input = Some(Rc::new(PausingHumanInput));
        });
        let vars = json!({ "name": "Ada", "header": format!("Bearer {TOKEN}"), "token": TOKEN });
        let run_id = engine
            .orchestrator
            .start_run(starting("greet", vars), None)
            .await
            .unwrap();
        engine.orchestrator.run(&run_id).await.unwrap();

        let events = engine.orchestrator.stores().events.read(&run_id).await.unwrap();
        let log = stringify(&to_value(&events));
        assert!(!log.contains(TOKEN), "{log}");

        // A case is made only from a finished run of its own of this very definition.
        let run = reduce_run(&events).unwrap().run;
        assert_eq!(run.status, RunStatus::Completed);
        assert!(run.dry_run.is_none() && run.origin.is_none() && run.parent_run_id.is_none());
        assert_eq!(
            (&run.workflow_id, &run.workflow_version),
            (&definition.id, &definition.version)
        );
        // The check it suggests.
        assert_eq!(run.outcome, Some(RunOutcome::Failure));

        let OrreryEventPayload::RunCreated(created) = &events[0].payload else {
            panic!("{log}")
        };
        // `name` is copied, `header` is missing because it is redacted, and `token` because it is protected:
        // its value is the mark alone, or the log would be taken for a private one.
        let vars: BTreeMap<&str, _> = created
            .vars
            .iter()
            .map(|(name, value)| (name.as_str(), value))
            .collect();
        let copied = json!("Ada");
        let redacted = json!("Bearer [REDACTED]");
        let protected = json!("[REDACTED]");
        assert_eq!(
            vars,
            BTreeMap::from([("name", &copied), ("header", &redacted), ("token", &protected)]),
        );
        assert_eq!(sensitive_input_names(definition.input_schema.as_ref()), ["token"]);
    });
}
