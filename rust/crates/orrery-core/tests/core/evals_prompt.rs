//! Testing one prompt template by itself (#2472): the workflow made for it, and what its cases leave
//! out. Port of packages/core/test/evals-prompt-2472.test.ts.

use std::rc::Rc;

use orrery_core::evals::{EvalValidationContext, eval_prompt_workflow, parse_eval_suite, validate_eval_suite};
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::{
    UnlistedWorkflowKind, ValidationContext, unlisted_workflow_id, unlisted_workflow_kind, validate_workflow,
};
use orrery_js::json::{self, to_value};
use orrery_model::workflow::{ValidationIssue, ValidationResult};
use orrery_model::{EvalSuite, EvalTargetTemplate, NodeDef};
use serde_json::{Value, json};

fn templates(body: &str) -> TemplateRegistry {
    let mut registry = TemplateRegistry::default();
    register(&mut registry, "id: review\nname: Review\nproduces: review", body);
    registry
}

fn register(registry: &mut TemplateRegistry, head: &str, body: &str) {
    let text = format!("---\n{head}\n---\n{body}");
    registry.register_source(&text, None).expect("a template");
}

fn suite(vars: &Value, more: &str) -> EvalSuite {
    let vars = json::stringify(vars);
    let text = format!(
        "\nid: s\ntarget: {{ template: review, agent: {{ role: reviewer }} }}\ncases: [{{ id: a, vars: {vars} \
         }}]\ngraders: [{{ id: made, type: text, artifact: review, contains: x }}]\n{more}"
    );
    parse_eval_suite(&text, "eval suite").expect("a suite")
}

fn validate(suite: &EvalSuite, templates: &TemplateRegistry) -> ValidationResult {
    let context = EvalValidationContext {
        templates: Some(templates),
        ..EvalValidationContext::default()
    };
    validate_eval_suite(suite, &context).expect("checked")
}

fn check(body: &str, vars: Value, more: &str, others: &[(&str, &str)]) -> ValidationResult {
    let mut registry = templates(body);
    for (id, text) in others {
        register(&mut registry, &format!("id: {id}"), text);
    }
    let context = EvalValidationContext {
        templates: Some(&registry),
        has_agent: Some(Rc::new(|_| true)),
        ..EvalValidationContext::default()
    };
    validate_eval_suite(&suite(&vars, more), &context).expect("checked")
}

fn errors(body: &str, vars: Value) -> Vec<ValidationIssue> {
    check(body, vars, "", &[]).errors
}

fn paths(issues: &[ValidationIssue]) -> Vec<&str> {
    issues.iter().map(|issue| issue.path.as_str()).collect()
}

mod the_workflow_a_prompt_is_tested_through {
    use pretty_assertions::assert_eq;

    use super::*;

    fn target(template: &str, role: &str) -> EvalTargetTemplate {
        json::from_value(json!({ "template": template, "agent": { "role": role } })).expect("a target")
    }

    fn produced(definition: &orrery_model::WorkflowDefinition) -> Vec<Value> {
        let agents = definition.nodes.values().filter_map(|node| match node {
            NodeDef::Agent(node) => Some(to_value(node)),
            _ => None,
        });
        agents.collect()
    }

    #[test]
    fn is_one_agent_step_that_uses_the_template_and_makes_what_the_template_says() {
        let target = target("review", "reviewer");
        let made = eval_prompt_workflow(&target, &suite(&json!({}), ""), &templates("Hi")).expect("made");
        let context = ValidationContext {
            has_template: Some(Rc::new(|_| true)),
            ..ValidationContext::default()
        };
        let result = validate_workflow(&made, &context);
        assert!(result.ok, "{:?}", result.errors);
        let agents = produced(&made);
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0]["template"], "review");
        assert_eq!(agents[0]["agent"], json!({ "role": "reviewer" }));
        let produces = agents[0]["produces"].as_array().expect("a list");
        assert_eq!(produces.len(), 1);
        assert_eq!(produces[0]["kind"], "review");
        assert_eq!(produces[0]["path"], ".orrery/evals/review.md");
    }

    #[test]
    fn calls_the_result_result_when_the_template_does_not_name_a_kind() {
        let mut registry = templates("Hi");
        register(&mut registry, "id: bare", "Hi");
        let target = target("bare", "reviewer");
        let made = eval_prompt_workflow(&target, &suite(&json!({}), ""), &registry).expect("made");
        assert_eq!(to_value(&made.nodes["prompt"])["produces"][0]["kind"], "result");
    }

    #[test]
    fn has_an_id_of_its_own_for_each_content_and_the_same_one_every_time() {
        let id = |role: &str| {
            let made = eval_prompt_workflow(&target("review", role), &suite(&json!({}), ""), &templates("Hi"));
            made.expect("made").id
        };
        assert_eq!(id("a"), id("a"));
        assert_ne!(id("a"), id("b"));
        assert_eq!(unlisted_workflow_kind(&id("a")), Some(UnlistedWorkflowKind::EvalPrompt));
    }

    #[test]
    fn is_told_apart_from_a_workflow_whose_id_only_looks_like_one() {
        let id = unlisted_workflow_id(UnlistedWorkflowKind::EvalPrompt, "x");
        assert_eq!(unlisted_workflow_kind(&id), Some(UnlistedWorkflowKind::EvalPrompt));
        for id in [
            "orrery-eval-prompt",
            "orrery-eval-prompt-mine",
            "my-orrery-eval-prompt",
            "eval-prompt",
        ] {
            assert_eq!(unlisted_workflow_kind(id), None);
        }
    }
}

mod the_values_a_case_has_to_give {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn reports_what_a_template_reads_and_the_case_leaves_out() {
        let cases: [(&str, &str, Value, &[&str]); 16] = [
            ("a value", "{{ vars.diff }}", json!({}), &["cases.0.vars.diff"]),
            (
                "a field of one",
                "{{ vars.pr.title }}",
                json!({ "pr": {} }),
                &["cases.0.vars.pr.title"],
            ),
            (
                "a list to go over",
                "{{#each vars.files as f}}{{ f }}{{/each}}",
                json!({}),
                &["cases.0.vars.files"],
            ),
            (
                "a field of a list's item",
                "{{#each vars.files as f}}{{ f.path }}{{/each}}",
                json!({ "files": [{}] }),
                &["cases.0.vars"],
            ),
            (
                "an argument",
                "{{ join(vars.names, ', ') }}",
                json!({}),
                &["cases.0.vars.names"],
            ),
            (
                "a value behind a branch that is taken",
                "{{#if vars.a}}{{ vars.b }}{{/if}}",
                json!({ "a": 1 }),
                &["cases.0.vars.b"],
            ),
            (
                "a fallback that is missing too",
                "{{ default(vars.a, vars.b) }}",
                json!({}),
                &["cases.0.vars.b"],
            ),
            (
                "a work item",
                "{{ workItem.title }}",
                json!({}),
                &["cases.0.vars.workItem.title"],
            ),
            (
                "a branch only the run decides",
                "{{#if run.parent}}{{ vars.a }}{{else}}{{ vars.b }}{{/if}}",
                json!({}),
                &["cases.0.vars.a", "cases.0.vars.b"],
            ),
            (
                "one the run decides with the case",
                "{{#if vars.on && step.attempt > 1}}{{ vars.a }}{{/if}}",
                json!({ "on": 1 }),
                &["cases.0.vars.a"],
            ),
            (
                "one the run decides inside a value",
                "{{ workspace.branch == 'x' ? vars.a : 'b' }}",
                json!({}),
                &["cases.0.vars.a"],
            ),
            (
                "one for when the run has nothing",
                "{{ run.parent || vars.a }}{{ default(memory, vars.b) }}",
                json!({}),
                &["cases.0.vars.a", "cases.0.vars.b"],
            ),
            (
                "one inside a list the run has",
                "{{#each deliverables as d, i}}{{#if i}}{{ vars.a }}{{/if}}{{ d.path }}{{/each}}",
                json!({}),
                &["cases.0.vars.a"],
            ),
            (
                "one the run chooses",
                "{{ vars.by[workspace.branch] }}",
                json!({ "by": { "branch": "x" } }),
                &["cases.0.vars.by.?"],
            ),
            (
                "the same value read twice",
                "{{ vars.diff }}{{ vars.diff }}",
                json!({}),
                &["cases.0.vars.diff"],
            ),
            // Not in the TypeScript test: nothing is missing twice for being read in two ways.
            (
                "a value read plainly and as a list",
                "{{ vars.xs }}{{#each vars.xs as x}}{{ x }}{{/each}}",
                json!({}),
                &["cases.0.vars.xs"],
            ),
        ];
        for (name, body, vars, expected) in cases {
            assert_eq!(paths(&errors(body, vars)), expected, "{name}");
        }
    }

    #[test]
    fn accepts_what_a_case_need_not_give() {
        for (name, body, vars) in [
            ("one that is there", "{{ vars.diff }}", json!({ "diff": "x" })),
            (
                "one that is null on purpose",
                "{{ vars.diff }}",
                json!({ "diff": null }),
            ),
            (
                "one asked about in a condition",
                "{{#if vars.a}}{{ vars.a.b }}{{else}}none{{/if}}",
                json!({}),
            ),
            (
                "one with a fallback",
                "{{ vars.a || 'none' }}{{ default(vars.b, 'none') }}",
                json!({}),
            ),
            ("one that is compared", "{{ vars.a == 'x' ? 'yes' : 'no' }}", json!({})),
            (
                "what a run supplies",
                "{{ workspace.cwd }}{{ run.id }}{{ memory }}{{ now }}",
                json!({}),
            ),
            (
                "a branch the case rules out",
                "{{#if run.parent && vars.on}}{{ vars.a }}{{/if}}{{ (vars.on && now) ? vars.a : 'b' }}",
                json!({ "on": false }),
            ),
            (
                "a case's own value called what a run's is",
                "{{#each vars.xs as run}}{{#if run.a}}{{ vars.a }}{{/if}}{{/each}}",
                json!({ "xs": [{ "a": 0 }] }),
            ),
            (
                "an empty list",
                "{{#each vars.files as f}}{{ f.path }}{{/each}}",
                json!({ "files": [] }),
            ),
        ] {
            assert_eq!(errors(body, vars), [], "{name}");
        }
    }

    #[test]
    fn names_the_value_and_the_template_and_never_a_value() {
        assert_eq!(
            errors("{{ vars.diff }} {{ vars.note }}", json!({ "note": "private words" })),
            [ValidationIssue::new(
                "cases.0.vars.diff",
                "is missing, and the prompt template \"review\" reads it"
            )]
        );
    }

    #[test]
    fn says_once_what_no_case_can_give() {
        let errors = errors("{{ artifacts.spec.content }}{{ request.title }}", json!({}));
        assert_eq!(paths(&errors), ["target.template", "target.template"]);
        assert!(errors[0].message.contains("\"artifacts.spec.content\", which"));
        assert!(errors[1].message.contains("\"request.title\", which"));
    }

    #[test]
    fn looks_in_partials_and_in_every_variants_pack() {
        let errors = check(
            "{{> part }}",
            json!({}),
            "variants: [{ id: a }, { id: b, overrides: { templatePack: strict } }]",
            &[("part", "{{ vars.one }}"), ("strict/review", "{{ vars.two }}")],
        )
        .errors;
        assert_eq!(paths(&errors), ["cases.0.vars.one", "cases.0.vars.two"]);
        assert!(errors[1].message.contains("\"strict/review\""));
    }

    #[test]
    fn stops_at_the_bounds_a_preview_has_and_quotes_nothing() {
        let big = errors("{{ vars.big }}", json!({ "big": "private".repeat(40_000) }));
        assert_eq!(paths(&big), ["cases.0"]);
        assert!(big[0].message.ends_with("output bound exceeded"));
        assert!(!big[0].message.contains("private"));
        let each = "{{#each vars.xs as a}}{{#each vars.xs as b}}.{{/each}}{{/each}}";
        let many = errors(each, json!({ "xs": vec![1; 1_000] }));
        assert!(many[0].message.contains("operation bound"));
    }

    #[test]
    fn refuses_a_template_that_cannot_be_rendered() {
        let errors = errors("{{> nowhere }}", json!({}));
        assert_eq!(paths(&errors), ["cases.0"]);
        assert!(errors[0].message.contains("partial 'nowhere' not found"));
    }

    #[test]
    fn holds_a_work_item_to_what_a_run_accepts_in_every_case_once_one_gives_it() {
        let item = json!({ "slug": "one", "title": "One", "description": "Do it" });
        assert_eq!(errors("{{ workItem.title }}", json!({ "workItem": item })), []);
        let bare = errors("{{ workItem.title }}", json!({ "workItem": { "title": "One" } }));
        assert_eq!(paths(&bare), ["cases.0.vars.workItem"]);
        let mut two = suite(&json!({ "workItem": item }), "");
        let mut second = two.cases[0].clone();
        second.id = "b".to_owned();
        second.vars.clear();
        two.cases.push(second);
        assert_eq!(
            paths(&validate(&two, &templates("Hi")).errors),
            ["cases.1.vars.workItem"]
        );
    }
}

mod a_prompts_variants_and_graders {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn warns_of_a_variant_that_changes_nothing() {
        let result = check(
            "Hi",
            json!({}),
            "variants: [{ id: a }, { id: b, overrides: { templatePack: other, roles: { builder: x } } }]",
            &[("plan", "p"), ("other/plan", "q")],
        );
        assert_eq!(result.errors, []);
        assert_eq!(
            paths(&result.warnings),
            [
                "variants.1.overrides.templatePack",
                "variants.1.overrides.roles.builder"
            ]
        );
    }

    #[test]
    fn refuses_a_pack_whose_template_makes_something_else_and_takes_one_that_does_not_say() {
        let packed = |head: &str| {
            let mut registry = templates("Hi");
            register(&mut registry, &format!("id: strict/review\n{head}"), "Hello");
            let more = "variants: [{ id: a }, { id: b, overrides: { templatePack: strict } }]";
            validate(&suite(&json!({}), more), &registry).errors
        };
        assert_eq!(
            packed("produces: plan"),
            [ValidationIssue::new(
                "variants.1.overrides.templatePack",
                "its template \"strict/review\" produces \"plan\", but the trials of \"review\" make \"review\""
            )]
        );
        assert_eq!(packed("produces: review"), []);
        assert_eq!(packed("name: Strict"), []);
    }

    #[test]
    fn warns_of_a_grader_that_reads_what_the_prompt_does_not_make_and_refuses_an_answer() {
        let mut whole = to_value(&suite(&json!({}), ""));
        whole["graders"][0]["artifact"] = json!("plan");
        whole["answers"] = json!({ "ok": "go" });
        let result = validate(&json::from_value(whole).expect("a suite"), &templates("Hi"));
        assert_eq!(paths(&result.warnings), ["graders.0"]);
        assert_eq!(paths(&result.errors), ["answers.ok"]);
    }

    #[test]
    fn finds_an_unknown_template_and_pack_in_the_templates_themselves() {
        let more = "variants: [{ id: a, overrides: { templatePack: none } }]";
        let mut whole = to_value(&suite(&json!({}), more));
        whole["target"]["template"] = json!("nope");
        let result = validate(&json::from_value(whole).expect("a suite"), &templates("Hi"));
        assert_eq!(
            paths(&result.errors),
            ["target.template", "variants.0.overrides.templatePack"]
        );
    }
}
