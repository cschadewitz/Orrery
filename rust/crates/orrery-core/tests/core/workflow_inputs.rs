//! packages/core/test/workflow-inputs.test.ts. Typed launch inputs (#330): the declaration's load-time
//! rules and the pure validator that admission and preflight share.

use orrery_core::workflow::parse_workflow;
use orrery_js::json::{Exotic, from_value};
use orrery_model::workflow::ValidationIssue;
use orrery_model::workflow_inputs::{
    WorkflowInputsResult, redact_workflow_input_schema, sensitive_input_names, validate_workflow_inputs,
};
use orrery_model::{WorkflowDefinition, WorkflowInputSchema};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const GRAPH: &str = "
start: s
nodes:
  s: { type: start }
  e: { type: end }
edges:
  - { from: s, to: e }
";

fn wf(extra: &str) -> WorkflowDefinition {
    parse_workflow(&format!("id: typed\nname: typed\n{extra}\n{GRAPH}"), "<inline>").unwrap()
}

/// The `issues` a definition that fails the schema reports.
fn load_issues(extra: &str) -> Vec<(String, String)> {
    let error = parse_workflow(&format!("id: typed\nname: typed\n{extra}\n{GRAPH}"), "<inline>").unwrap_err();
    assert_eq!(error.code(), "WORKFLOW_INVALID");
    let issues = error.details().unwrap()["issues"].as_array().unwrap().clone();
    let text = |issue: &Value, key: &str| issue[key].as_str().unwrap().to_owned();
    issues
        .iter()
        .map(|issue| (text(issue, "path"), text(issue, "message")))
        .collect()
}

fn check(definition: &WorkflowDefinition, supplied: &Value) -> WorkflowInputsResult {
    let supplied = supplied.as_object().unwrap();
    validate_workflow_inputs(&definition.vars, definition.input_schema.as_ref(), supplied)
}

fn typed() -> WorkflowDefinition {
    wf(r#"
vars:
  mode: fast
inputSchema:
  fields:
    title: { type: string, required: true, minLength: 3, maxLength: 20, pattern: "^[A-Z]" }
    count: { type: integer, default: 2, minimum: 1, maximum: 5 }
    ratio: { type: number, minimum: 0, maximum: 1 }
    dryRun: { type: boolean, default: false }
    mode: { type: string, enum: [fast, slow] }
    tags: { type: array, items: { type: string }, minItems: 1, maxItems: 3 }
    repo:
      type: object
      additionalProperties: false
      properties:
        url: { type: string, required: true }
        branches: { type: array, items: { type: string } }
    note: { type: string, nullable: true }
"#)
}

/// What an ordinary launch gives [`typed`], with `more` on top.
fn good(more: Value) -> Value {
    let mut vars = json!({ "title": "Add login", "repo": { "url": "git@x" } });
    for (name, value) in more.as_object().unwrap() {
        vars[name] = value.clone();
    }
    vars
}

fn issues(expected: &[(&str, &str)]) -> Vec<ValidationIssue> {
    let issue = |&(path, message): &(&str, &str)| ValidationIssue::new(path, message);
    expected.iter().map(issue).collect()
}

mod legacy_input_descriptions {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn still_load_as_documentation_and_check_nothing() {
        let definition = wf("inputs:\n  title: What to build\nvars:\n  count: 1");
        assert_eq!(json!(definition.inputs), json!({ "title": "What to build" }));
        assert!(definition.input_schema.is_none());
        let result = check(&definition, &json!({ "count": "anything", "extra": true }));
        assert_eq!(
            json!(result.validation),
            json!({ "ok": true, "errors": [], "warnings": [] })
        );
        // Exactly the merge runs have always started with.
        assert_eq!(json!(result.vars), json!({ "count": "anything", "extra": true }));
    }

    #[test]
    fn keeps_descriptions_and_a_declaration_side_by_side() {
        let definition = wf("inputs:\n  title: What to build\ninputSchema:\n  fields:\n    title: { type: string }");
        assert_eq!(json!(definition.inputs), json!({ "title": "What to build" }));
        assert_eq!(
            json!(definition.input_schema.unwrap().fields["title"]),
            json!({ "type": "string" })
        );
    }
}

mod declarations_are_checked_at_load_time {
    use super::*;

    #[test]
    fn refuses() {
        for (name, field, path) in [
            ("an unknown type", "x: { type: date }", "fields.x.type"),
            (
                "an unknown key (a typo)",
                "x: { type: string, requried: true }",
                "fields.x",
            ),
            (
                "a constraint for another type",
                r#"x: { type: number, pattern: "a" }"#,
                "fields.x.pattern",
            ),
            (
                "an enum on a structured type",
                "x: { type: object, enum: [a] }",
                "fields.x.enum",
            ),
            (
                "an enum value of the wrong type",
                "x: { type: integer, enum: [1, 1.5] }",
                "fields.x.enum.1",
            ),
            (
                "contradictory bounds",
                "x: { type: number, minimum: 5, maximum: 1 }",
                "fields.x.minimum",
            ),
            (
                "an invalid pattern",
                r#"x: { type: string, pattern: "(" }"#,
                "fields.x.pattern",
            ),
            (
                "a default its declaration refuses",
                r#"x: { type: integer, default: "3" }"#,
                "fields.x.default",
            ),
            (
                "a default outside its bounds",
                "x: { type: integer, default: 9, maximum: 5 }",
                "fields.x.default",
            ),
            (
                "a nested default",
                "x: { type: object, properties: { y: { type: string, default: a } } }",
                "fields.x.properties.y.default",
            ),
        ] {
            let found = load_issues(&format!("inputSchema:\n  fields:\n    {field}"));
            let path = format!("inputSchema.{path}");
            assert!(found.iter().any(|(at, _)| *at == path), "{name}: {found:?}");
        }
    }

    #[test]
    fn refuses_an_unknown_unknown_key_policy() {
        let found = load_issues("inputSchema:\n  unknown: ignore\n  fields: {}");
        assert!(found.iter().any(|(at, _)| at == "inputSchema.unknown"), "{found:?}");
    }

    #[test]
    fn never_quotes_a_sensitive_default_it_refuses() {
        let found = load_issues(
            "inputSchema:\n  fields:\n    token: { type: string, sensitive: true, minLength: 40, default: hunter2 }",
        );
        assert!(!format!("{found:?}").contains("hunter2"));
    }
}

#[test]
fn resolves_defaults_then_workflow_vars_then_supplied_vars() {
    let definition = wf("
vars: { count: 3, dryRun: true }
inputSchema:
  fields:
    count: { type: integer, default: 1 }
    dryRun: { type: boolean, default: false }
    level: { type: string, default: low }");
    assert_eq!(
        json!(check(&definition, &json!({ "count": 4 })).vars),
        json!({ "count": 4, "dryRun": true, "level": "low" })
    );
    assert_eq!(
        json!(check(&definition, &json!({})).vars),
        json!({ "count": 3, "dryRun": true, "level": "low" })
    );
}

fn from_schema(schema: Value) -> WorkflowDefinition {
    let mut definition = wf("");
    let schema: WorkflowInputSchema = from_value(schema).unwrap();
    definition.input_schema = Some(schema);
    definition
}

#[test]
fn does_not_resolve_omitted_prototype_named_inputs() {
    let definition =
        from_schema(json!({ "fields": { "constructor": { "type": "string" }, "toString": { "type": "string" } } }));
    assert!(check(&definition, &json!({})).validation.ok);
    let supplied = json!({ "constructor": "own", "toString": "text" });
    assert_eq!(json!(check(&definition, &supplied).vars), supplied);
}

#[test]
fn cannot_satisfy_required_fields_by_a_supplied_proto() {
    let definition = wf("inputSchema:\n  fields:\n    count: { type: integer, required: true }");
    let result = check(&definition, &json!({ "__proto__": { "count": 2 } }));
    assert_eq!(result.validation.errors, issues(&[("vars.count", "is required")]));
    assert!(result.vars.is_empty());
    let supplied = json!({ "__proto__": { "count": 2 }, "count": 3 });
    let result = check(&definition, &supplied);
    assert!(result.validation.ok);
    assert_eq!(json!(result.vars), supplied);
}

#[test]
fn preserves_proto_defaults_and_overrides_as_data() {
    let mut definition = from_schema(json!({ "fields": { "__proto__": { "type": "string", "default": "default" } } }));
    assert_eq!(
        json!(check(&definition, &json!({})).vars),
        json!({ "__proto__": "default" })
    );
    definition.vars.insert("__proto__".to_owned(), json!("workflow"));
    assert_eq!(
        json!(check(&definition, &json!({})).vars),
        json!({ "__proto__": "workflow" })
    );
    let supplied = json!({ "__proto__": "supplied" });
    assert_eq!(json!(check(&definition, &supplied).vars), supplied);
}

#[test]
fn treats_an_explicit_undefined_as_absent_rather_than_clearing_a_default() {
    let supplied = good(json!({ "count": Exotic::Undefined.into_value() }));
    assert_eq!(check(&typed(), &supplied).vars["count"], json!(2));
}

#[test]
fn is_deterministic() {
    let supplied = good(json!({ "tags": ["a"] }));
    let first = check(&typed(), &supplied);
    assert_eq!(first, check(&typed(), &supplied));
    assert!(first.validation.ok);
    assert_eq!(
        json!(first.vars),
        good(json!({ "tags": ["a"], "count": 2, "dryRun": false, "mode": "fast" }))
    );
}

#[test]
fn reports_every_failure_with_a_field_path_and_returns_no_vars() {
    let result = check(
        &typed(),
        &json!({
            "title": "no",
            "count": 9,
            "ratio": -0.5,
            "mode": "medium",
            "tags": [],
            "repo": { "branches": ["main", 7], "extra": 1 },
            "note": null,
            "dryRun": null,
        }),
    );
    assert!(result.vars.is_empty());
    assert!(!result.validation.ok);
    assert_eq!(
        result.validation.errors,
        issues(&[
            ("vars.title", "must be at least 3 characters"),
            ("vars.title", "must match /^[A-Z]/"),
            ("vars.count", "must be at most 5"),
            ("vars.ratio", "must be at least 0"),
            ("vars.dryRun", "must not be null"),
            ("vars.mode", "must be one of: fast, slow"),
            ("vars.tags", "must have at least 1 items"),
            ("vars.repo.url", "is required"),
            ("vars.repo.branches[1]", "expected string, got number"),
            ("vars.repo.extra", "is not a declared property"),
        ])
    );
}

#[test]
fn requires_a_required_input_that_nothing_supplies() {
    let result = check(&typed(), &json!({ "repo": { "url": "u" } }));
    assert_eq!(result.validation.errors, issues(&[("vars.title", "is required")]));
}

#[test]
fn does_not_coerce() {
    for (name, vars, path, message) in [
        (
            "a numeric string for an integer",
            json!({ "count": "3" }),
            "vars.count",
            "expected integer, got string",
        ),
        (
            "a fraction for an integer",
            json!({ "count": 2.5 }),
            "vars.count",
            "expected integer, got a fraction",
        ),
        (
            "a boolean string",
            json!({ "dryRun": "true" }),
            "vars.dryRun",
            "expected boolean, got string",
        ),
        (
            "a number for a string",
            json!({ "title": 12345 }),
            "vars.title",
            "expected string, got number",
        ),
        (
            "an array for an object",
            json!({ "repo": [] }),
            "vars.repo",
            "expected object, got array",
        ),
        (
            "an object for an array",
            json!({ "tags": {} }),
            "vars.tags",
            "expected array, got object",
        ),
        (
            "a non-finite number",
            json!({ "ratio": Exotic::Infinity.into_value() }),
            "vars.ratio",
            "expected number, got non-finite number",
        ),
    ] {
        let result = check(&typed(), &good(vars));
        assert_eq!(result.validation.errors, issues(&[(path, message)]), "{name}");
    }
}

#[test]
fn accepts_null_only_where_declared_nullable() {
    assert!(check(&typed(), &good(json!({ "note": null }))).validation.ok);
    assert_eq!(
        check(&typed(), &good(json!({ "title": null }))).validation.errors,
        issues(&[("vars.title", "must not be null")])
    );
}

mod unknown_vars {
    use pretty_assertions::assert_eq;

    use super::*;

    fn declared(policy: Option<&str>) -> WorkflowDefinition {
        let policy = policy
            .map(|policy| format!("  unknown: {policy}\n"))
            .unwrap_or_default();
        wf(&format!(
            "vars: {{ internal: 1 }}\ninputSchema:\n{policy}  fields:\n    a: {{ type: string }}"
        ))
    }

    #[test]
    fn pass_through_silently_by_default() {
        let result = check(&declared(None), &json!({ "a": "x", "inherited": true }));
        assert_eq!(
            json!(result.validation),
            json!({ "ok": true, "errors": [], "warnings": [] })
        );
        assert_eq!(
            json!(result.vars),
            json!({ "a": "x", "internal": 1, "inherited": true })
        );
    }

    #[test]
    fn pass_through_with_a_warning_under_warn() {
        let result = check(&declared(Some("warn")), &json!({ "a": "x", "inherited": true }));
        assert!(result.validation.ok);
        assert_eq!(result.validation.errors, []);
        assert_eq!(
            result.validation.warnings,
            issues(&[("vars.inherited", "is not a declared input; it is passed through")])
        );
        assert_eq!(result.vars["inherited"], json!(true));
    }

    #[test]
    fn are_refused_under_reject_but_the_workflows_own_vars_are_not_unknown() {
        let reject = declared(Some("reject"));
        assert!(check(&reject, &json!({ "a": "x", "internal": 2 })).validation.ok);
        assert_eq!(
            check(&reject, &json!({ "a": "x", "inherited": true }))
                .validation
                .errors,
            issues(&[("vars.inherited", "is not a declared input")])
        );
    }
}

mod sensitive_inputs {
    use orrery_js::regexp;
    use pretty_assertions::assert_eq;

    use super::*;

    fn definition() -> WorkflowDefinition {
        wf(r#"
vars: { apiKey: sk-default-secret }
inputSchema:
  fields:
    apiKey: { type: string, sensitive: true, pattern: "^sk-", enum: [sk-default-secret, sk-other-secret] }
    auth:
      type: object
      sensitive: true
      properties:
        token: { type: string, enum: [tok-secret] }
    open: { type: string, enum: [visible], default: visible }"#)
    }

    #[test]
    fn never_echo_values_patterns_or_allowed_values_in_diagnostics() {
        let supplied = json!({ "apiKey": "pk-leaked-value", "auth": { "token": "tok-leaked" } });
        let errors = check(&definition(), &supplied).validation.errors;
        assert_eq!(
            errors,
            issues(&[
                ("vars.apiKey", "does not match the declared pattern"),
                ("vars.apiKey", "is not one of the declared values"),
                ("vars.auth.token", "is not one of the declared values"),
            ])
        );
        assert!(!regexp!(r"secret|leaked|\^sk-").test(&json!(errors).to_string()));
    }

    #[test]
    fn keeps_sensitive_dynamic_keys_out_of_diagnostics_while_preserving_declared_paths() {
        let definition = wf("inputSchema:
  fields:
    auth:
      type: object
      sensitive: true
      additionalProperties: false
      properties:
        nested:
          type: array
          items:
            type: object
            additionalProperties: false
            properties:
              token: { type: string, required: true }
    public:
      type: object
      additionalProperties: false");
        let supplied = json!({
            "auth": { "SENSITIVE_KEY": "value", "nested": [{ "NESTED_SECRET": "value" }] },
            "public": { "extra": "value" },
        });
        let result = check(&definition, &supplied);
        assert_eq!(
            result.validation.errors,
            issues(&[
                ("vars.auth.nested[0].token", "is required"),
                ("vars.auth.nested[0]", "is not a declared property"),
                ("vars.auth", "is not a declared property"),
                ("vars.public.extra", "is not a declared property"),
            ])
        );
        let text = json!(result.validation).to_string();
        assert!(!regexp!("SENSITIVE_KEY|NESTED_SECRET").test(&text));
    }

    #[test]
    fn are_redacted_from_discovery_at_every_depth() {
        let schema = definition().input_schema.unwrap();
        let redacted = json!(redact_workflow_input_schema(&schema));
        assert_eq!(
            redacted["fields"]["apiKey"],
            json!({ "type": "string", "sensitive": true, "pattern": "^sk-" })
        );
        assert_eq!(
            redacted["fields"]["auth"]["properties"]["token"],
            json!({ "type": "string" })
        );
        assert_eq!(
            redacted["fields"]["open"],
            json!({ "type": "string", "enum": ["visible"], "default": "visible" })
        );
        assert!(!redacted.to_string().contains("secret"));
        assert_eq!(sensitive_input_names(Some(&schema)), ["apiKey", "auth"]);
    }
}
