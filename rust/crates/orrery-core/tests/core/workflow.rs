//! packages/core/test/workflow.test.ts

use std::cell::RefCell;
use std::rc::Rc;

use orrery_core::workflow::{
    NodeIssue, NodeValidation, ValidationContext, parse_workflow, to_mermaid, validate_workflow,
};
use orrery_js::json::from_value;
use orrery_js::regexp::RegExp;
use orrery_model::workflow::ValidationIssue;
use orrery_model::{CompletionPolicyMode, NodeDef, SubworkflowRef, WorkflowDefinition};
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::support::repo_file;

fn parse(text: &str) -> WorkflowDefinition {
    parse_workflow(text, "<inline>").unwrap()
}

fn any_matches(issues: &[ValidationIssue], pattern: &str) {
    let pattern = RegExp::new(pattern, "").unwrap();
    assert!(
        issues.iter().any(|issue| pattern.test(&issue.message)),
        "{pattern:?}: {issues:?}"
    );
}

#[test]
fn parses_and_validates_the_shipped_workflows() {
    for file in ["workflows/ai-sdlc.yaml", "workflows/program.yaml"] {
        let definition = parse_workflow(&repo_file(file), file).unwrap();
        let context = ValidationContext {
            has_template: Some(Rc::new(|id| id.starts_with("sdlc/") || id.starts_with("program/"))),
            has_workflow: Some(Rc::new(|id| id == "ai-sdlc" || id == "program")),
            ..ValidationContext::default()
        };
        let result = validate_workflow(&definition, &context);
        assert_eq!(result.errors, []);
        assert_eq!(result.warnings, []);
        assert!(to_mermaid(&definition, None).contains("flowchart TD"));
    }
}

#[test]
fn catches_structural_mistakes() {
    // A `WorkflowDefinition` is the parsed shape, so the options are already the objects that
    // `GateOptionSchema` produces: a bare "yes" in the YAML is what becomes this (#247).
    let definition: WorkflowDefinition = from_value(json!({
        "id": "bad",
        "name": "bad",
        "version": "1",
        "vars": {},
        "inputs": {},
        "start": "start",
        "nodes": {
            "start": { "type": "start" },
            "a": {
                "type": "agent",
                "agent": "x",
                "inputs": [],
                "produces": [],
                "completion": { "mode": "turn-end", "maxFollowUps": 1, "maxAttempts": 1 },
                "vars": {},
            },
            "d": {
                "type": "decision",
                "source": { "kind": "expression", "expr": "a ==" },
                "options": [{ "id": "yes", "label": "yes" }],
            },
            "orphan": { "type": "set", "vars": {} },
            "end": { "type": "end", "outcome": "success" },
        },
        "edges": [
            { "from": "start", "to": "a" },
            { "from": "a", "to": "d" },
            { "from": "d", "to": "end" },
            { "from": "d", "to": "end" },
            { "from": "orphan", "to": "end" },
            { "from": "end", "to": "a" },
            { "from": "a", "to": "missing" },
        ],
    }))
    .unwrap();
    let result = validate_workflow(&definition, &ValidationContext::default());
    any_matches(&result.errors, "needs a 'template' id or an inline 'prompt'");
    any_matches(&result.errors, "at most one unconditional");
    any_matches(&result.errors, "unexpected token");
    any_matches(&result.errors, "edge target 'missing' does not exist");
    any_matches(&result.errors, "end node 'end' cannot have outgoing edges");
    any_matches(&result.warnings, "'orphan' is unreachable");
}

#[test]
fn warns_when_artifact_present_has_no_required_deliverable_to_wait_for() {
    let mut definition = parse(
        r#"
id: optional-only
name: optional-only
start: s
nodes:
  s: { type: start }
  a:
    type: agent
    agent: x
    prompt: "write a plan if you like"
    produces: [{ kind: plan, path: plan.md, required: false }]
    completion: { mode: artifact-present }
  e: { type: end }
edges: [{ from: s, to: a }, { from: a, to: e }]
"#,
    );
    let warnings =
        |definition: &WorkflowDefinition| validate_workflow(definition, &ValidationContext::default()).warnings;
    assert!(validate_workflow(&definition, &ValidationContext::default()).ok);
    let found = warnings(&definition);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].path, "workflow(optional-only).nodes.a.completion.mode");
    any_matches(&found, "no required deliverable");

    let mut set = |required: bool, mode: CompletionPolicyMode| {
        let Some(NodeDef::Agent(agent)) = definition.nodes.get_mut("a") else {
            panic!("expected agent node")
        };
        agent.produces[0].required = required;
        agent.completion.mode = mode;
        warnings(&definition)
    };
    // Marking one deliverable required (the default) clears the warning.
    assert_eq!(set(true, CompletionPolicyMode::ArtifactPresent), []);
    // turn-end mode with only optional deliverables is fine: nothing is watched.
    assert_eq!(set(false, CompletionPolicyMode::TurnEnd), []);
}

#[test]
fn checks_expressions_in_the_vars_of_every_node_that_has_any() {
    let definition = parse(
        r#"
id: bad-vars
name: bad-vars
start: s
nodes:
  s: { type: start }
  a:
    type: agent
    agent: x
    prompt: "hi"
    vars: { slug: "=vars.slug +", ok: "=upper(vars.slug)", plain: "no equals here" }
  sub: { type: subworkflow, workflow: child, vars: { n: "=1 +" } }
  st: { type: set, vars: { m: "=2 +" } }
  e: { type: end }
edges: [{ from: s, to: a }, { from: a, to: sub }, { from: sub, to: st }, { from: st, to: e }]
"#,
    );
    let context = ValidationContext {
        has_workflow: Some(Rc::new(|_| true)),
        ..ValidationContext::default()
    };
    let result = validate_workflow(&definition, &context);
    let paths: Vec<&str> = result.errors.iter().map(|issue| issue.path.as_str()).collect();
    for path in ["a.vars.slug", "sub.vars.n", "st.vars.m"] {
        let path = format!("workflow(bad-vars).nodes.{path}");
        assert!(paths.contains(&path.as_str()), "{path}: {paths:?}");
    }
    // Valid expressions and literals are left alone.
    assert!(!paths.contains(&"workflow(bad-vars).nodes.a.vars.ok"));
    assert!(!paths.contains(&"workflow(bad-vars).nodes.a.vars.plain"));
}

#[test]
fn parses_nested_loop_bodies_and_custom_nodes() {
    let definition = parse(
        r#"
id: nested
name: nested
start: s
nodes:
  s: { type: start }
  l:
    type: loop
    mode: while
    condition: "iteration < 2"
    body:
      graph:
        start: s
        nodes:
          s: { type: start }
          c: { type: "custom:hello", greeting: hi }
          e: { type: end }
        edges: [{ from: s, to: c }, { from: c, to: e }]
  e: { type: end }
edges: [{ from: s, to: l }, { from: l, to: e }]
"#,
    );
    assert!(validate_workflow(&definition, &ValidationContext::default()).ok);
    let NodeDef::Loop(node) = &definition.nodes["l"] else {
        panic!("expected a loop")
    };
    let SubworkflowRef::Graph(body) = &node.body else {
        panic!("expected an inline graph")
    };
    assert_eq!(body.graph.nodes["c"].r#type(), "custom:hello");
}

/// #308
#[test]
fn lets_the_context_check_a_custom_nodes_fields_with_issue_paths_under_the_node() {
    let definition = parse(
        r#"
id: custom
name: custom
start: s
nodes:
  s: { type: start }
  eval: { type: "custom:jev-eval", model: jev-latest }
  other: { type: "custom:other" }
  e: { type: end }
edges: [{ from: s, to: eval }, { from: eval, to: other }, { from: other, to: e }]
"#,
    );
    let asked = Rc::new(RefCell::new(Vec::new()));
    let issue = |path: Option<&str>, message: &str| NodeIssue {
        path: path.map(str::to_owned),
        message: message.to_owned(),
    };
    let context = ValidationContext {
        validate_custom_node: Some(Rc::new({
            let asked = asked.clone();
            move |node| {
                asked.borrow_mut().push(node.r#type().to_owned());
                // A bare segment and a dotted one both land under the node's path.
                (node.r#type() == "custom:jev-eval").then(|| NodeValidation {
                    errors: vec![issue(Some("rubric"), "Required"), issue(Some(".model"), "alias")],
                    warnings: vec![issue(None, "unpinned")],
                })
            }
        })),
        ..ValidationContext::default()
    };
    let result = validate_workflow(&definition, &context);
    assert_eq!(*asked.borrow(), ["custom:jev-eval", "custom:other"]);
    assert!(!result.ok);
    assert_eq!(
        result.errors,
        [
            ValidationIssue::new("workflow(custom).nodes.eval.rubric", "Required"),
            ValidationIssue::new("workflow(custom).nodes.eval.model", "alias"),
        ]
    );
    assert_eq!(
        result.warnings,
        [ValidationIssue::new("workflow(custom).nodes.eval", "unpinned")]
    );
    // Without the hook the same definition validates the way it always did.
    assert!(validate_workflow(&definition, &ValidationContext::default()).ok);
}
