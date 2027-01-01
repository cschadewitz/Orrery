//! packages/core/test/phone-gate-476.test.ts: a gate marked `phone: continue-or-stop` is verified from
//! the graph when the workflow is loaded (#476, protocol 2.172). One option must route past the gate,
//! the other to an `end` that stops the run, and anything else is refused with a reason. Then what the
//! check says of made-up gates, against what TypeScript says (rust/vectors/core/phone-gate.rec.mjs).

use orrery_core::workflow::{
    PHONE_GATE_SHAPE, PHONE_GATE_STEP_NAME_MAX, PhoneGate, ValidationContext, ValidationResult, parse_workflow,
    phone_gate_of, validate_workflow,
};
use orrery_js::json::{self, Value};
use orrery_model::WorkflowDefinition;
use orrery_schema::Parse as _;
use orrery_vectors::{Answer, load};
use pretty_assertions::assert_eq;
use serde::Deserialize;
use serde_json::json;

fn workflow(gate: &str, edges: &str, extra: &str) -> String {
    format!(
        r#"id: release
name: Release
version: "1"
start: start
nodes:
  start: {{type: start}}
  deploy: {gate}
  ship: {{type: set, vars: {{shipped: true}}}}
  stopped: {{type: end, outcome: cancelled}}
  failed: {{type: end, outcome: failure}}
  done: {{type: end}}
{extra}edges:
  - {{from: start, to: deploy}}
  - {{from: ship, to: done}}
{edges}
"#
    )
}

const MARKED: &str = r#"{type: gate, phone: continue-or-stop, question: "Ship it?", options: [go, halt]}"#;

type Checked = Option<Result<PhoneGate, Vec<String>>>;

fn check(yaml: &str, node_id: &str) -> (ValidationResult, Checked) {
    let definition = parse_workflow(yaml, "release.yaml").unwrap();
    let result = validate_workflow(&definition, &ValidationContext::default());
    (result, phone_gate_of(&definition, node_id))
}

fn messages(result: &ValidationResult) -> Vec<&str> {
    result.errors.iter().map(|error| error.message.as_str()).collect()
}

fn gate(continue_option_id: &str, stop_option_id: &str) -> Checked {
    Some(Ok(PhoneGate {
        shape: PHONE_GATE_SHAPE.to_owned(),
        step_name: "deploy".to_owned(),
        continue_option_id: continue_option_id.to_owned(),
        stop_option_id: stop_option_id.to_owned(),
    }))
}

#[test]
fn verifies_a_marked_gate_from_its_graph_one_option_continues_the_other_stops() {
    for edges in [
        r#"  - {from: deploy, to: ship, when: "choice == 'go'"}
  - {from: deploy, to: stopped, when: "choice == 'halt'"}"#,
        // The stop option first, double quotes, and an unconditional edge for the other option.
        r#"  - {from: deploy, to: failed, when: 'choice == "halt"'}
  - {from: deploy, to: ship}"#,
        // The continue option named, the stop option by the default edge.
        r#"  - {from: deploy, to: stopped}
  - {from: deploy, to: ship, when: "choice=='go'"}"#,
    ] {
        let (result, found) = check(&workflow(MARKED, edges, ""), "deploy");
        assert_eq!(messages(&result), Vec::<&str>::new(), "{edges}");
        assert_eq!(found, gate("go", "halt"), "{edges}");
    }
}

#[test]
fn takes_the_effects_from_the_edges_never_from_the_option_order_ids_or_labels() {
    let options = r#"{type: gate, phone: continue-or-stop, question: "Roll back?", options: [{id: approve, label: "Stop everything"}, {id: reject, label: "Keep going"}]}"#;
    let edges = r#"  - {from: deploy, to: stopped, when: "choice == 'approve'"}
  - {from: deploy, to: ship, when: "choice == 'reject'"}"#;
    let (result, found) = check(&workflow(options, edges, ""), "deploy");
    assert_eq!(messages(&result), Vec::<&str>::new());
    assert_eq!(found, gate("reject", "approve"));
}

#[test]
fn an_end_with_outcome_success_continues_the_run_finishes_past_the_gate() {
    let edges = r#"  - {from: deploy, to: done, when: "choice == 'go'"}
  - {from: deploy, to: stopped, when: "choice == 'halt'"}"#;
    assert_eq!(check(&workflow(MARKED, edges, ""), "deploy").1, gate("go", "halt"));
}

#[test]
fn leaves_an_unmarked_gate_alone() {
    let edges = r#"  - {from: deploy, to: ship, when: "choice == 'go'"}
  - {from: deploy, to: ship, when: "choice == 'halt'"}"#;
    let unmarked = r#"{type: gate, question: "Ship it?", options: [go, halt]}"#;
    let (result, found) = check(&workflow(unmarked, edges, ""), "deploy");
    assert_eq!(messages(&result), Vec::<&str>::new());
    assert_eq!(found, None);
}

#[test]
fn refuses_a_marked_gate_whose_graph_does_not_prove_both_effects() {
    const ONE_STOPS: &str = "one option whose edge goes to an end node";
    for (what, gate, edges, message) in [
        (
            "both options continue",
            MARKED,
            r#"  - {from: deploy, to: ship, when: "choice == 'go'"}
  - {from: deploy, to: ship, when: "choice == 'halt'"}"#,
            ONE_STOPS,
        ),
        (
            "both options stop",
            MARKED,
            r#"  - {from: deploy, to: stopped, when: "choice == 'go'"}
  - {from: deploy, to: failed, when: "choice == 'halt'"}"#,
            ONE_STOPS,
        ),
        (
            "the stop goes to a successful end",
            MARKED,
            r#"  - {from: deploy, to: ship, when: "choice == 'go'"}
  - {from: deploy, to: done, when: "choice == 'halt'"}"#,
            ONE_STOPS,
        ),
        (
            "three options",
            "{type: gate, phone: continue-or-stop, question: q, options: [go, halt, later]}",
            r#"  - {from: deploy, to: ship, when: "choice == 'go'"}
  - {from: deploy, to: stopped}"#,
            "exactly two options",
        ),
        (
            "the default approve / reject with no edges for them",
            "{type: gate, phone: continue-or-stop, question: q}",
            "  - {from: deploy, to: ship}",
            "exactly two outgoing edges",
        ),
        (
            "a condition that is not a plain choice",
            MARKED,
            r#"  - {from: deploy, to: ship, when: "choice == 'go' || vars.force"}
  - {from: deploy, to: stopped}"#,
            r#"exactly "choice == '<id>'""#,
        ),
        (
            "an edge for an option the gate does not offer",
            MARKED,
            r#"  - {from: deploy, to: ship, when: "choice == 'yes'"}
  - {from: deploy, to: stopped}"#,
            "'yes', which is not an option",
        ),
        (
            "a third edge",
            MARKED,
            r#"  - {from: deploy, to: ship, when: "choice == 'go'"}
  - {from: deploy, to: stopped, when: "choice == 'halt'"}
  - {from: deploy, to: done}"#,
            "exactly two outgoing edges",
        ),
        (
            "two edges for one option",
            MARKED,
            r#"  - {from: deploy, to: ship, when: "choice == 'go'"}
  - {from: deploy, to: stopped, when: "choice == 'go'"}"#,
            "two edges select option 'go'",
        ),
        (
            "another marker",
            "{type: gate, phone: approve, question: q, options: [go, halt]}",
            r#"  - {from: deploy, to: ship, when: "choice == 'go'"}
  - {from: deploy, to: stopped, when: "choice == 'halt'"}"#,
            "phone must be 'continue-or-stop'",
        ),
    ] {
        let (result, found) = check(&workflow(gate, edges, ""), "deploy");
        assert!(!result.ok, "{what}");
        let mut errors = result.errors.iter().filter(|e| e.path.ends_with(".nodes.deploy.phone"));
        assert!(
            errors.any(|error| error.message.contains(message)),
            "{what}: {result:?}"
        );
        assert!(matches!(found, Some(Err(_))), "{what}: {found:?}");
    }
}

#[test]
fn refuses_a_step_name_longer_than_a_phone_shows() {
    let id = "d".repeat(PHONE_GATE_STEP_NAME_MAX + 1);
    let edges = format!(
        r#"  - {{from: deploy, to: {id}}}
  - {{from: {id}, to: ship, when: "choice == 'go'"}}
  - {{from: {id}, to: stopped, when: "choice == 'halt'"}}"#
    );
    let yaml = workflow("{type: set, vars: {}}", &edges, &format!("  {id}: {MARKED}\n"));
    let (result, found) = check(&yaml, &id);
    let messages = messages(&result).join("\n");
    assert!(messages.contains("at most 80 characters"), "{messages}");
    assert!(matches!(found, Some(Err(_))), "{found:?}");
}

#[test]
fn checks_a_marked_gate_inside_a_loop_body_too() {
    let yaml = format!(
        r#"id: nested
name: nested
version: "1"
start: start
nodes:
  start: {{type: start}}
  each:
    type: loop
    mode: while
    condition: "false"
    body:
      graph:
        start: s
        nodes:
          s: {{type: start}}
          deploy: {MARKED}
          e: {{type: end}}
        edges: [{{from: s, to: deploy}}, {{from: deploy, to: e, when: "choice == 'go'"}}, {{from: deploy, to: e, when: "choice == 'halt'"}}]
  done: {{type: end}}
edges: [{{from: start, to: each}}, {{from: each, to: done}}]
"#
    );
    let (result, _) = check(&yaml, "deploy");
    assert!(
        result.errors.iter().any(|e| e.path.ends_with(".nodes.deploy.phone")),
        "{result:?}"
    );
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Case {
    definition: Value,
    node_id: String,
}

#[test]
fn says_of_a_made_up_gate_what_typescript_says() {
    load("core/phone-gate.check").check(|case| {
        let Case { definition, node_id } = case.input();
        let definition = WorkflowDefinition::parse(&definition).unwrap();
        let found = phone_gate_of(&definition, &node_id).map(|found| match found {
            Ok(gate) => json!({
                "ok": true,
                "gate": {
                    "shape": gate.shape,
                    "stepName": gate.step_name,
                    "continueOptionId": gate.continue_option_id,
                    "stopOptionId": gate.stop_option_id,
                },
            }),
            Err(problems) => json!({ "ok": false, "problems": problems }),
        });
        let result = validate_workflow(&definition, &ValidationContext::default());
        let errors: Vec<_> = result
            .errors
            .iter()
            .map(|error| [&error.path, &error.message])
            .collect();
        Answer::json(&json::to_value(&json!({ "found": found, "errors": errors })))
    });
}
