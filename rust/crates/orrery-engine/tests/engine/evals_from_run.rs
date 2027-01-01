//! An eval case from a run the engine really ran (#2470): its public log is enough, and holds no protected
//! value. From packages/engine/test/evals-from-run-2470.test.ts.

use std::rc::Rc;
use std::sync::Arc;

use orrery_base::json;
use orrery_core::evals::{EvalValidationContext, eval_case_from_run, parse_eval_suite, validate_eval_suite};
use orrery_js::json::{stringify, to_value};
use orrery_run::human_input::PausingHumanInput;
use orrery_run::orchestrator::Orchestrator as _;
use orrery_testkit::{assert_includes, local};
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
fn names_the_protected_inputs_holds_none_of_their_values_and_fits_the_workflow() {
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
        let made = eval_case_from_run(&events, &definition, None).unwrap();
        let outcome = json!({ "type": "outcome", "expect": "failure" });
        assert_includes(&made.case, json!({ "vars": { "name": "Ada" }, "graders": [outcome] }));
        let missing: Vec<(&str, &str)> = made.missing.iter().map(|m| (&*m.name, &*m.message)).collect();
        let [header, token] = missing[..] else {
            panic!("{missing:?}")
        };
        assert!(
            header.0 == "header" && header.1.contains("held a protected value"),
            "{header:?}"
        );
        assert!(
            token.0 == "token" && token.1.contains("is a protected input"),
            "{token:?}"
        );
        assert!(!format!("{made:?}").contains(TOKEN), "{made:?}");

        let suite = json!({ "id": "s", "target": { "workflow": "greet" }, "cases": [to_value(&made.case)] });
        let suite = parse_eval_suite(&stringify(&suite), "s.json").unwrap();
        let definition = Arc::new(definition);
        let context = EvalValidationContext {
            workflow: Some(Rc::new(move |_, _| Some(definition.clone()))),
            ..EvalValidationContext::default()
        };
        assert_eq!(validate_eval_suite(&suite, &context).unwrap().errors, []);
    });
}
