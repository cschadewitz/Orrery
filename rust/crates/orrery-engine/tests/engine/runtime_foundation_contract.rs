//! Existing validation seams and valid omissions the independent #314/#330 branches preserve. From
//! packages/engine/test/runtime-foundation-contract.test.ts.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Result, json};
use orrery_core::workflow::{NodeIssue, NodeValidation, ValidationContext, ValidationResult, validate_workflow};
use orrery_engine::executors::builtin_executors;
use orrery_js::json::to_value;
use orrery_model::{NodeDef, WorkflowDefinition};
use orrery_run::step::{NodeExecutor, NodeExecutorRegistry, StepContext, StepOutcome};
use pretty_assertions::assert_eq;

use crate::support::{completed, workflow};

fn validated(definition: &WorkflowDefinition, executors: &NodeExecutorRegistry) -> ValidationResult {
    let context = ValidationContext {
        validate_custom_node: Some(Rc::new(|node| executors.validate_node(node))),
        ..ValidationContext::default()
    };
    validate_workflow(definition, &context)
}

#[test]
fn keeps_legacy_input_descriptions_vars_and_valid_builtin_omissions() {
    let def = workflow(
        r#"
id: compatibility
name: compatibility
inputs:
  count: Number of items
vars:
  count: 2
start: s
nodes:
  s: { type: start }
  wait: { type: "custom:plan-await" }
  matrix: { type: "custom:decision-matrix" }
  e: { type: end }
edges:
  - { from: s, to: wait }
  - { from: wait, to: matrix }
  - { from: matrix, to: e }
"#,
    );
    assert_eq!(to_value(&def.inputs), json!({ "count": "Number of items" }));
    assert_eq!(to_value(&def.vars), json!({ "count": 2 }));
    assert_eq!(
        to_value(&validated(&def, &builtin_executors())),
        json!({ "ok": true, "errors": [], "warnings": [] })
    );
}

/// A node type whose own check always finds the same.
struct Contract;

#[async_trait(?Send)]
impl NodeExecutor for Contract {
    fn node_type(&self) -> &'static str {
        "custom:contract-fixture"
    }

    fn validate(&self, _: &NodeDef) -> Option<NodeValidation> {
        let issue = |path: Option<&str>, message: &str| NodeIssue {
            path: path.map(str::to_owned),
            message: message.to_owned(),
        };
        Some(NodeValidation {
            errors: vec![
                issue(Some("field"), "Invalid field"),
                issue(Some(".other"), "Invalid other field"),
                issue(Some("[0]"), "Invalid entry"),
            ],
            warnings: vec![issue(None, "Whole-node warning")],
        })
    }

    async fn execute(&self, _: Rc<dyn StepContext>) -> Result<StepOutcome> {
        Ok(completed())
    }
}

#[test]
fn prefixes_node_relative_nested_diagnostics_exactly_once() {
    let executors = builtin_executors();
    executors.register(Rc::new(Contract));
    let def = workflow(
        r#"
id: nested-contract
name: nested-contract
start: s
nodes:
  s: { type: start }
  group:
    type: parallel
    branches:
      first:
        graph:
          start: s
          nodes:
            s: { type: start }
            check: { type: "custom:contract-fixture" }
          edges:
            - { from: s, to: check }
  e: { type: end }
edges:
  - { from: s, to: group }
  - { from: group, to: e }
"#,
    );
    let prefix = "workflow(nested-contract).nodes.group.branches.first.nodes.check";
    assert_eq!(
        to_value(&validated(&def, &executors)),
        json!({
            "ok": false,
            "errors": [
                { "path": format!("{prefix}.field"), "message": "Invalid field" },
                { "path": format!("{prefix}.other"), "message": "Invalid other field" },
                { "path": format!("{prefix}[0]"), "message": "Invalid entry" },
            ],
            "warnings": [{ "path": prefix, "message": "Whole-node warning" }],
        })
    );
}
