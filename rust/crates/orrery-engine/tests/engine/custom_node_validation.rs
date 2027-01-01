//! Two load-time checks the engine contributes to `validate_workflow`:
//!
//! - #308: a registered executor's `validate(node)` is what `NodeExecutorRegistry::validate_node`
//!   hands the validator for a `custom:*` node, and a type nobody registered is a warning that says
//!   the fields went unchecked rather than an error.
//! - #309: `validate_artifact` reads `requiredFields` and `fieldValues` as dotted paths into the
//!   artifact's data, the same path a decision's `field` reads with.
//!
//! From packages/engine/test/custom-node-validation.test.ts.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Json, Result, json};
use orrery_core::workflow::{NodeIssue, NodeValidation, ValidationContext, validate_workflow};
use orrery_engine::executors::agent_step::validate_artifact;
use orrery_engine::executors::builtin_executors;
use orrery_js::json::from_value;
use orrery_model::workflow::{ValidationIssue, ValidationResult};
use orrery_model::{ArtifactSpec, NodeDef, WorkflowDefinition};
use orrery_run::step::{NodeExecutor, NodeExecutorRegistry, StepContext, StepOutcome};
use pretty_assertions::assert_eq;

use crate::support::{completed, workflow};

/// A node type of a test's own that checks its fields.
pub struct Checked {
    pub node_type: &'static str,
    pub check: fn(&NodeDef) -> NodeValidation,
}

#[async_trait(?Send)]
impl NodeExecutor for Checked {
    fn node_type(&self) -> &str {
        self.node_type
    }

    async fn execute(&self, _: Rc<dyn StepContext>) -> Result<StepOutcome> {
        Ok(completed())
    }

    fn validate(&self, node: &NodeDef) -> Option<NodeValidation> {
        Some((self.check)(node))
    }
}

/// `validateWorkflow(definition, { validateCustomNode: (node) => executors.validateNode(node) })`.
pub fn validate(definition: &WorkflowDefinition, executors: &NodeExecutorRegistry) -> ValidationResult {
    let context = ValidationContext {
        validate_custom_node: Some(Rc::new(|node| executors.validate_node(node))),
        ..ValidationContext::default()
    };
    validate_workflow(definition, &context)
}

pub fn issue(path: &str, message: &str) -> NodeIssue {
    NodeIssue {
        path: Some(path.to_owned()),
        message: message.to_owned(),
    }
}

#[test]
fn asks_the_nodes_executor_warns_about_a_type_nobody_registered_and_has_no_opinion_on_a_builtin() {
    let executors = builtin_executors();
    executors.register(Rc::new(Checked {
        node_type: "custom:strict",
        check: |node| match node {
            NodeDef::Custom(node) if node.extra.contains_key("field") => NodeValidation::default(),
            _ => NodeValidation {
                errors: vec![issue("field", "Required")],
                ..NodeValidation::default()
            },
        },
    }));
    let definition = workflow(
        r#"
id: checked
name: checked
start: s
nodes:
  s: { type: start }
  ok: { type: "custom:strict", field: 1 }
  bad: { type: "custom:strict" }
  nobody: { type: "custom:nobody" }
  wait: { type: "custom:plan-await", phase: build }
  e: { type: end }
edges:
  - { from: s, to: ok }
  - { from: ok, to: bad }
  - { from: bad, to: nobody }
  - { from: nobody, to: wait }
  - { from: wait, to: e }
"#,
    );
    let checked = validate(&definition, &executors);
    assert!(!checked.ok);
    assert_eq!(
        checked.errors,
        [ValidationIssue::new("workflow(checked).nodes.bad.field", "Required")]
    );
    assert_eq!(
        checked.warnings,
        [ValidationIssue::new(
            "workflow(checked).nodes.nobody",
            "no executor is registered for 'custom:nobody'; its fields were not checked"
        )]
    );
}

fn spec(rules: Json) -> ArtifactSpec {
    let spec = json!({ "kind": "evaluation", "path": "evaluation.md", "required": true, "validate": rules });
    from_value(spec).expect("an artifact spec")
}

fn field_values() -> Json {
    json!({ "status": ["ok"], "answers.conflict.choice": ["consistent", "contradiction"] })
}

fn both_rules() -> ArtifactSpec {
    spec(json!({ "requiredFields": ["status", "answers.conflict.choice"], "fieldValues": field_values() }))
}

const NOT_ALLOWED: &str =
    "front matter field 'answers.conflict.choice' must be one of consistent, contradiction (got 'maybe')";

#[test]
fn reads_a_dotted_field_as_a_path_into_the_data_and_a_plain_key_as_the_top_level_field() {
    // #309
    let missing = Some("front matter field 'answers.conflict.choice' is missing");
    let consistent = json!({ "conflict": { "choice": "consistent" } });
    for (data, expected) in [
        (json!({ "status": "ok", "answers": consistent }), None),
        (json!({ "status": "ok", "answers": { "conflict": {} } }), missing),
        (json!({ "status": "ok", "answers": "none" }), missing),
        (
            json!({ "status": "ok", "answers": { "conflict": { "choice": "maybe" } } }),
            Some(NOT_ALLOWED),
        ),
        (
            json!({ "status": "failed", "answers": consistent }),
            Some("front matter field 'status' must be one of ok (got 'failed')"),
        ),
    ] {
        assert_eq!(
            validate_artifact(&both_rules(), &data, "").as_deref(),
            expected,
            "{data}"
        );
    }
}

#[test]
fn prefers_a_literal_dotted_key_for_required_fields_and_allowed_values() {
    let data = |literal: &str, nested: &str| {
        json!({
            "status": "ok",
            "answers.conflict.choice": literal,
            "answers": { "conflict": { "choice": nested } },
        })
    };
    let valid = data("consistent", "maybe");
    assert_eq!(validate_artifact(&both_rules(), &valid, ""), None);

    let invalid = data("maybe", "consistent");
    assert_eq!(
        validate_artifact(&both_rules(), &invalid, "").as_deref(),
        Some(NOT_ALLOWED)
    );
    // A fieldValues rule without requiredFields must still inspect an existing literal key.
    let values_only = spec(json!({ "fieldValues": field_values() }));
    assert_eq!(
        validate_artifact(&values_only, &invalid, "").as_deref(),
        Some(NOT_ALLOWED)
    );
}
