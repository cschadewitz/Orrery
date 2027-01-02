//! packages/core/test/one-off-2442.test.ts: what a one-off workflow graph may hold (#2442), and what a
//! run records of one (#2440). Then the check, the parts and the reach against what the TypeScript
//! answers (rust/vectors/core/one-off.rec.mjs).

use std::collections::HashMap;
use std::sync::Arc;

use orrery_core::events::{reduce_run, reduce_run_summary, run_summary};
use orrery_core::workflow::{
    CheckedOneOff, OneOffCheck, OneOffCheckContext, OneOffPart, OneOffReached, ValidationIssue, check_one_off_workflow,
    one_off_definition, one_off_parts, one_off_reach, one_off_revision, parse_workflow_document, workflow_revision,
};
use orrery_js::json;
use orrery_model::{
    AgentSelector, CheckOneOffWorkflowArgs, ONE_OFF_MAX_ISSUES, RunOneOffWorkflowArgs, WORKFLOW_DEFINITION_SCHEMA,
    WorkflowCapabilityScope, WorkflowDefinition,
};
use orrery_schema::Parse as _;
use orrery_vectors::Answer;
use pretty_assertions::assert_eq;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::edits::{Documents, From};
use crate::support::{Log, created, repo_file};

type Published = HashMap<String, Arc<WorkflowDefinition>>;

/// `below` with the fields of `more` over its own.
fn with(mut below: Value, more: Value) -> Value {
    let Value::Object(more) = more else {
        panic!("{more} is no object")
    };
    below.as_object_mut().unwrap().extend(more);
    below
}

/// Published workflows, which may hold what a one-off graph may not.
fn published() -> Published {
    let command = json!({ "type": "agent", "agent": "claude", "command": { "run": ["ls"] } });
    let publish = |id: &str, nodes: Value, more: Value| {
        let nodes = with(json!({ "start": { "type": "start" } }), nodes);
        let definition = with(
            json!({ "id": id, "name": id, "start": "start", "edges": [], "nodes": nodes }),
            more,
        );
        WorkflowDefinition::parse(&definition).unwrap()
    };
    let calls = |workflow: &str| json!({ "go": { "type": "subworkflow", "workflow": workflow } });
    let mut inner = publish(
        "inner",
        json!({
            "build": {
                "type": "parallel",
                "branches": { "b": { "graph": { "start": "run", "nodes": { "run": command }, "edges": [] } } },
            },
            "deploy": { "type": "custom:deploy" },
            "secret": {
                "type": "agent", "agent": "claude", "prompt": "x", "secretEnv": { "TOKEN": "token" }, "meta": { "x": 1 },
            },
            "ask": { "type": "gate", "question": "Go on?", "autoApproveWhen": "vars.quick" },
            "again": { "type": "subworkflow", "workflow": "outer" },
        }),
        json!({ "inputSchema": { "fields": { "token": { "type": "secret" } } } }),
    );
    // Set here because the schema refuses hooks while their flag is off, as it is in this run.
    inner.hooks = Some(Vec::new());
    inner.capabilities = Some(WorkflowCapabilityScope {
        hooks: true,
        ..Default::default()
    });
    let all = [
        publish("test-suite", json!({}), json!({})),
        publish(
            "outer",
            json!({ "next": { "type": "loop", "mode": "until", "condition": "true", "body": { "workflow": "inner" } } }),
            json!({}),
        ),
        inner,
        publish(
            "chooser",
            json!({
                "each": {
                    "type": "parallel",
                    "forEach": { "items": "[1]", "workflow": "vars.next", "body": { "workflow": "test-suite" } },
                },
            }),
            json!({}),
        ),
        publish("to-chooser", calls("chooser"), json!({})),
        publish(
            "literal",
            json!({ "each": { "type": "parallel", "forEach": { "items": "[1]", "workflow": "'inner'" } } }),
            json!({}),
        ),
        publish("broken", calls("gone"), json!({})),
    ];
    all.map(|definition| (definition.id.clone(), Arc::new(definition)))
        .into()
}

fn context(published: Published) -> OneOffCheckContext<'static> {
    OneOffCheckContext::new(
        move |id| published.get(id).cloned(),
        |id| id == "sdlc/review",
        |agent| {
            let name = match agent {
                AgentSelector::String(id) => id,
                AgentSelector::Id(agent) => &agent.id,
                AgentSelector::Role(agent) => &agent.role,
            };
            ["claude", "implementer"].contains(&name.as_str())
        },
    )
}

fn agent() -> Value {
    json!({ "type": "agent", "agent": "claude", "prompt": "Do the work" })
}

/// A graph that runs `steps` one after the other.
fn line(steps: Value) -> Value {
    let nodes = with(
        with(json!({ "start": { "type": "start" } }), steps),
        json!({ "end": { "type": "end" } }),
    );
    let ids: Vec<&String> = nodes.as_object().unwrap().keys().collect();
    let edges: Vec<Value> = ids.windows(2).map(|to| json!({ "from": to[0], "to": to[1] })).collect();
    json!({ "start": "start", "nodes": nodes, "edges": edges })
}

fn args(graph: Value, inputs: Value) -> CheckOneOffWorkflowArgs {
    let fields = |value| match value {
        Value::Object(fields) => fields.into_iter().collect(),
        other => panic!("{other} is no object"),
    };
    CheckOneOffWorkflowArgs {
        graph: fields(graph),
        inputs: fields(inputs),
    }
}

fn check_with(graph: Value, inputs: Value) -> OneOffCheck {
    check_one_off_workflow(&args(graph, inputs), &context(published()))
}

fn check(graph: Value) -> OneOffCheck {
    check_with(graph, json!({}))
}

fn valid(graph: Value) -> CheckedOneOff {
    let result = check(graph);
    assert_eq!(result.validation.errors, []);
    result.checked.expect("a valid graph")
}

fn errors(graph: Value) -> Vec<ValidationIssue> {
    check(graph).validation.errors
}

fn paths(graph: Value) -> Vec<String> {
    path_of(errors(graph))
}

fn path_of(issues: Vec<ValidationIssue>) -> Vec<String> {
    issues.into_iter().map(|issue| issue.path).collect()
}

fn issue(path: &str, message: &str) -> ValidationIssue {
    ValidationIssue::new(path, message)
}

fn until(body: Value) -> Value {
    json!({ "type": "loop", "mode": "until", "condition": "true", "body": body })
}

mod a_graph_a_one_off_workflow_may_run {
    use pretty_assertions::assert_eq;

    use super::*;

    #[track_caller]
    fn runs(steps: Value) {
        let result = check(line(steps));
        assert_eq!(result.validation.errors, []);
        assert!(result.validation.ok);
        let revision = result.checked.expect("a graph").revision;
        let digest = revision.strip_prefix("sha256:").expect("a digest");
        assert_eq!(digest.len(), 64);
        assert!(digest.chars().all(|char| matches!(char, '0'..='9' | 'a'..='f')));
    }

    #[test]
    fn a_straight_run() {
        runs(json!({
            "build": agent(),
            "review": { "type": "agent", "agent": "claude", "template": "sdlc/review" },
        }));
    }

    #[test]
    fn variables_and_a_loop() {
        runs(json!({
            "setup": { "type": "set", "vars": { "tries": 0 } },
            "fix": {
                "type": "loop",
                "mode": "until",
                "condition": "vars.done",
                "maxIterations": 3,
                "body": { "graph": line(json!({ "a": agent() })) },
            },
        }));
    }

    #[test]
    fn parallel_branches_one_a_published_workflow() {
        let branches = json!({ "a": { "graph": line(json!({ "a": agent() })) }, "b": { "workflow": "test-suite" } });
        runs(json!({ "both": { "type": "parallel", "branches": branches } }));
    }

    #[test]
    fn a_branch_for_each_item() {
        let body = json!({ "graph": line(json!({ "a": agent() })) });
        runs(json!({
            "each": { "type": "parallel", "forEach": { "items": "vars.files", "key": "item", "body": body } },
        }));
    }

    #[test]
    fn a_gate() {
        runs(json!({
            "ask": { "type": "gate", "question": "Go on?", "options": ["yes", { "id": "no", "label": "No" }] },
        }));
    }

    #[test]
    fn a_decision_an_agent_makes() {
        runs(json!({
            "pick": {
                "type": "decision",
                "source": { "kind": "agent", "agent": "claude", "prompt": "Which?" },
                "options": ["a", "b"],
            },
        }));
    }

    #[test]
    fn a_published_workflow() {
        runs(json!({
            "tests": { "type": "subworkflow", "workflow": "test-suite", "vars": { "x": "=vars.y" } },
        }));
    }

    #[test]
    fn answers_the_vars_a_run_starts_with_the_inputs_over_the_graphs_own() {
        let graph = with(
            line(json!({ "build": agent() })),
            json!({
                "vars": { "area": "app", "keep": 1 },
                "inputSchema": {
                    "fields": { "area": { "type": "string" }, "count": { "type": "integer", "default": 2 } },
                },
            }),
        );
        let result = check_with(graph, json!({ "area": "cli" }));
        assert!(result.validation.ok);
        let vars = Value::Object(result.checked.unwrap().vars);
        assert_eq!(vars, json!({ "area": "cli", "keep": 1, "count": 2 }));
    }

    #[test]
    fn becomes_a_workflow_under_the_id_it_is_given_unchanged_by_being_stored_and_read_back() {
        let CheckedOneOff { graph, revision, .. } = valid(line(json!({ "build": agent() })));
        let definition = one_off_definition(&graph, "orrery-one-off-1", "Tidy up");
        let named = (&*definition.id, &*definition.name, &*definition.version);
        assert_eq!(named, ("orrery-one-off-1", "Tidy up", "1"));
        let stored = json::parse(&json::stringify(&definition)).unwrap();
        let read = WorkflowDefinition::parse(&stored).unwrap();
        assert_eq!(read, definition);
        let graph = orrery_core::workflow::OneOffGraph {
            start: read.start,
            nodes: read.nodes,
            edges: read.edges,
            vars: read.vars,
            input_schema: None,
        };
        assert_eq!(one_off_revision(&graph), revision);
    }

    #[test]
    fn has_one_revision_however_it_is_written_and_another_when_a_prompt_changes() {
        let revision = |graph: Value| valid(graph).revision;
        let graph = line(json!({ "build": agent() }));
        let reordered: Value = graph
            .as_object()
            .unwrap()
            .iter()
            .rev()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        let spelled_out = orrery_model::AGENT_NODE_SCHEMA.safe_parse(&agent()).unwrap();
        assert_ne!(spelled_out, agent());
        let spelled_out = line(json!({ "build": spelled_out }));
        assert_eq!(revision(reordered), revision(graph.clone()));
        assert_eq!(revision(spelled_out), revision(graph.clone()));
        let other = line(json!({ "build": with(agent(), json!({ "prompt": "Other work" })) }));
        assert_ne!(revision(other), revision(graph));
    }
}

mod what_a_one_off_graph_may_not_hold {
    use pretty_assertions::assert_eq;

    use super::*;

    /// Each kind of thing, where it is under its step, and a step with it.
    fn refusals() -> Vec<(&'static str, &'static str, Value)> {
        let with_agent = |more: Value| with(agent(), more);
        let disable = json!({ "skills": { "disable": ["s"] } });
        vec![
            ("a plugin step", ".type", json!({ "type": "custom:deploy" })),
            (
                "a command step",
                ".command",
                json!({ "type": "agent", "agent": "claude", "command": { "run": ["ls"] } }),
            ),
            ("hooks", ".hooks", with_agent(json!({ "hooks": [] }))),
            (
                "secrets",
                ".secretEnv",
                with_agent(json!({ "secretEnv": { "TOKEN": "token" } })),
            ),
            (
                "peer collaboration",
                ".collaboration",
                with_agent(json!({ "collaboration": { "groups": ["g"] } })),
            ),
            (
                "a capability change",
                ".capabilities",
                with_agent(json!({ "capabilities": disable })),
            ),
            (
                "a session fork",
                ".fork",
                with_agent(json!({ "fork": { "from": "start" } })),
            ),
            ("subagents", ".subagents", with_agent(json!({ "subagents": [] }))),
            (
                "a code review step",
                ".review",
                json!({ "type": "agent", "agent": "claude", "review": { "target": "uncommitted-changes" } }),
            ),
            (
                "a capability change on a deciding agent",
                ".source.capabilities",
                json!({
                    "type": "decision",
                    "options": ["a"],
                    "source": { "kind": "agent", "agent": "claude", "prompt": "?", "capabilities": disable },
                }),
            ),
            (
                "a workflow chosen while it runs",
                ".forEach.workflow",
                json!({
                    "type": "parallel",
                    "forEach": { "items": "[1]", "workflow": "item", "body": { "workflow": "test-suite" } },
                }),
            ),
            (
                "an expression as a workflow id",
                ".workflow",
                json!({ "type": "subworkflow", "workflow": "=vars.next" }),
            ),
        ]
    }

    fn refuses(at: &str, graph: impl Fn(Value) -> Value) {
        for (what, sub, step) in refusals() {
            let found = paths(graph(step));
            assert!(found.contains(&format!("{at}{sub}")), "{what}: {found:?}");
        }
    }

    fn x(step: Value) -> Value {
        line(json!({ "x": step }))
    }

    #[test]
    fn refuses_it_at_the_top() {
        refuses("graph.nodes.x", x);
    }

    #[test]
    fn refuses_it_in_a_loops_body() {
        refuses("graph.nodes.l.body.graph.nodes.x", |step| {
            line(json!({ "l": until(json!({ "graph": x(step) })) }))
        });
    }

    #[test]
    fn refuses_it_in_a_parallel_branch() {
        refuses("graph.nodes.p.branches.b.graph.nodes.x", |step| {
            line(json!({ "p": { "type": "parallel", "branches": { "b": { "graph": x(step) } } } }))
        });
    }

    #[test]
    fn refuses_it_in_a_for_each_body_inside_a_loop() {
        refuses("graph.nodes.l.body.graph.nodes.p.forEach.body.graph.nodes.x", |step| {
            let each = json!({ "items": "[1]", "body": { "graph": x(step) } });
            let graph = line(json!({ "p": { "type": "parallel", "forEach": each } }));
            line(json!({ "l": until(json!({ "graph": graph })) }))
        });
    }

    #[test]
    fn says_why_in_words_an_agent_can_act_on() {
        assert_eq!(
            errors(line(json!({ "x": { "type": "custom:deploy" } }))),
            [issue(
                "graph.nodes.x.type",
                "a one-off workflow cannot have plugin steps"
            )]
        );
    }

    #[test]
    fn refuses_workflow_wide_settings_and_only_warns_about_the_labels_orrery_sets_itself() {
        let settings = json!({ "hooks": [], "capabilities": {}, "usageLimits": {}, "inputs": {}, "meta": {} });
        let fields = settings.as_object().unwrap().keys();
        let expected: Vec<String> = fields.map(|field| format!("graph.{field}")).collect();
        let build = || line(json!({ "build": agent() }));
        assert_eq!(paths(with(build(), settings)), expected);

        let labels = json!({ "id": "Not An Id", "version": 2, "name": "", "description": "d" });
        let labelled = check(with(build(), labels));
        assert_eq!(
            path_of(labelled.validation.warnings),
            ["graph.id", "graph.version", "graph.name", "graph.description"]
        );
        assert_eq!(labelled.checked.unwrap().revision, valid(build()).revision);
    }

    #[test]
    fn refuses_a_field_it_does_not_know_instead_of_dropping_it_at_any_depth() {
        let more = json!({
            "maxTurns": 3,
            "completion": { "timeout": 5 },
            "produces": [{ "kind": "spec", "path": "s.md", "must": true }],
        });
        assert_eq!(
            paths(line(json!({ "build": with(agent(), more) }))),
            [
                "graph.nodes.build.maxTurns",
                "graph.nodes.build.completion.timeout",
                "graph.nodes.build.produces[0].must",
            ]
        );
    }

    #[test]
    fn refuses_secret_and_sensitive_inputs() {
        let fields = json!({
            "key": { "type": "secret" },
            "o": { "type": "object", "properties": { "p": { "type": "string", "sensitive": true } } },
        });
        let graph = with(
            line(json!({ "build": agent() })),
            json!({ "inputSchema": { "fields": fields } }),
        );
        assert_eq!(
            paths(graph),
            [
                "graph.inputSchema.fields.key.type",
                "graph.inputSchema.fields.o.properties.p.sensitive",
            ]
        );
    }
}

mod what_a_check_reports {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn reports_what_is_unknown_and_an_invalid_input_together() {
        let graph = with(
            line(json!({
                "a": with(agent(), json!({ "agent": "nobody" })),
                "b": with(agent(), json!({ "agent": { "role": "nobody" } })),
                "c": { "type": "agent", "agent": "claude", "template": "nothing" },
                "d": { "type": "subworkflow", "workflow": "nothing" },
            })),
            json!({ "inputSchema": { "fields": { "count": { "type": "integer", "required": true } } } }),
        );
        assert_eq!(
            path_of(check_with(graph, json!({ "count": "three" })).validation.errors),
            [
                "graph.nodes.a.agent",
                "graph.nodes.b.agent",
                "graph.nodes.c.template",
                "graph.nodes.d.workflow",
                "inputs.count",
            ]
        );
    }

    #[test]
    fn names_the_place_of_a_wrong_value_and_what_was_wanted() {
        let found = errors(line(json!({
            "x": { "type": "agent", "agent": 5, "prompt": "p" },
            "y": { "type": "loop", "mode": "often" },
        })));
        assert!(found[0].message.starts_with("must name an agent"), "{found:?}");
        assert_eq!(
            path_of(found),
            ["graph.nodes.x.agent", "graph.nodes.y.body", "graph.nodes.y.mode"]
        );
    }

    #[test]
    fn says_how_to_name_an_agent_for_a_step_and_for_a_decision_an_agent_makes() {
        let message = r#"must name an agent: "<agent id>", { id: "..." } or { role: "..." }"#;
        assert_eq!(
            errors(line(json!({ "build": { "type": "agent", "prompt": "x" } }))),
            [issue("graph.nodes.build.agent", message)]
        );
        let source = json!({ "kind": "agent", "agent": 5, "prompt": "x" });
        let found = errors(line(
            json!({ "pick": { "type": "decision", "options": ["a", "b"], "source": source } }),
        ));
        assert!(
            found.contains(&issue("graph.nodes.pick.source.agent", message)),
            "{found:?}"
        );
    }

    #[test]
    fn answers_something_for_arguments_that_are_no_graph_at_all() {
        assert_eq!(paths(json!({})), ["graph.start", "graph.nodes"]);
        assert_eq!(
            paths(json!({ "start": "s", "nodes": { "s": null }, "edges": {} })),
            ["graph.nodes.s", "graph.edges"]
        );
        let proto = json!({ "start": "s", "nodes": { "s": { "type": "start" }, "__proto__": { "type": "end" } } });
        assert!(paths(proto).contains(&"graph.nodes.__proto__".to_owned()));
        assert_eq!(
            paths(line(json!({ "x": { "type": "constructor" } }))),
            ["graph.nodes.x.type"]
        );
    }

    #[test]
    fn finds_what_is_wrong_with_the_graphs_routes_too() {
        let edges = json!({ "edges": [{ "from": "start", "to": "nowhere" }] });
        let found = errors(with(line(json!({ "build": agent() })), edges));
        assert!(
            found.contains(&issue("graph.edges[0]", "edge target 'nowhere' does not exist")),
            "{found:?}"
        );
    }

    mod a_file_the_agent_does_not_get {
        use pretty_assertions::assert_eq;

        use super::*;

        const HIDDEN: &str = ".orrery/work/verdict.md";

        fn verdict(more: Value) -> Value {
            let file = json!({ "kind": "decision", "name": "verdict", "path": HIDDEN });
            with(agent(), json!({ "produces": [with(file, more)] }))
        }

        fn used(prompt: &str, more: Value) -> Vec<ValidationIssue> {
            let used = with(with(agent(), json!({ "prompt": prompt })), more);
            errors(line(json!({ "look": verdict(json!({})), "use": used })))
        }

        fn listed() -> Value {
            json!({ "inputs": [{ "name": "verdict" }] })
        }

        fn unseen() -> ValidationIssue {
            issue(
                "graph.nodes.use.inputs[0]",
                "the agent does not see this file: put {{ inputs['verdict'].content }} in the prompt",
            )
        }

        fn by_path(path: &str, more: &str) -> ValidationIssue {
            let message = format!(
                "names '{path}', where Orrery does not keep the file 'verdict': {more}list it under 'inputs' and put {{{{ inputs['verdict'].content }}}} in the prompt"
            );
            issue("graph.nodes.use.prompt", &message)
        }

        // Both are what Claude Haiku 5.5 wrote in run 53231885298.
        #[test]
        fn is_told_when_it_is_listed_and_not_in_the_prompt_or_only_named_by_its_path() {
            assert_eq!(used("Fix what the verdict found.", listed()), [unseen()]);
            assert_eq!(
                used(
                    &format!("Read the verdict file at {HIDDEN} for the evidence."),
                    json!({})
                ),
                [by_path(HIDDEN, "")]
            );
        }

        /// Every error and warning.
        fn told(graph: Value) -> (Vec<ValidationIssue>, Vec<ValidationIssue>) {
            let found = check(graph).validation;
            (found.errors, found.warnings)
        }

        fn told_of(prompt: &str, more: Value) -> (Vec<ValidationIssue>, Vec<ValidationIssue>) {
            let used = with(with(agent(), json!({ "prompt": prompt })), more);
            told(line(json!({ "look": verdict(json!({})), "use": used })))
        }

        #[test]
        fn is_not_told_when_the_prompt_shows_it_however_it_is_written() {
            for prompt in [
                "{{ inputs.verdict.content }}\nIt was at .orrery/work/verdict.md.",
                "{{ inputs['verdict'].content }}",
                "{{ inputs.verdict }}",
                "{{ inputs }}",
                "{{ artifacts.verdict.data.cause }}",
                "{{ artifactsByKind.decision.content }}",
                "{{#if inputs.verdict}}Found: {{ inputs.verdict.content }}{{/if}}",
                "{{#if exists(inputs.verdict.content)}}{{ inputs.verdict.content }}{{else}}Nothing.{{/if}}",
                "{{#if !empty(inputs.verdict)}}{{ inputs.verdict.content }}{{/if}}",
                "{{#each inputs as file}}{{ file[1].content }}{{/each}}",
                "{{#each values(inputs) as file}}{{#if file.content}}{{ file.name }}: {{ file.content }}{{/if}}{{/each}}",
                "{{#each inputs.verdict.data.causes as cause}}- {{ cause }}{{/each}}",
                "{{ default(inputs.verdict.content, 'nothing') }}",
                "{{ inputs.verdict && inputs.verdict.content }}",
                "{{ inputs.verdict ? 'Found: ' + trim(inputs.verdict.content) : 'Nothing.' }}",
                "{{ join(pluck(values(inputs), 'content'), '') }}{{ inputs.verdict.content }}",
            ] {
                assert_eq!(told_of(prompt, listed()), (vec![], vec![]), "{prompt}");
            }
            // Shown without being listed, by a step that is given it all the same.
            assert_eq!(told_of("{{ artifacts.verdict.content }}", json!({})), (vec![], vec![]));
            let aliased = json!({ "inputs": [{ "name": "verdict", "as": "why" }] });
            assert_eq!(told_of("{{ inputs.why.content }}", aliased), (vec![], vec![]));
            for input in [json!({ "kind": "decision" }), json!({ "fromNode": "look" })] {
                let inputs = json!({ "inputs": [input] });
                assert_eq!(told_of("{{ inputs.verdict.content }}", inputs), (vec![], vec![]));
            }
        }

        #[test]
        fn is_told_when_the_prompt_only_says_something_about_it() {
            for prompt in [
                "Fix the finding at {{ inputs.verdict.path }}",
                "{{ inputs.verdict != null }}",
                "{{ exists(inputs.verdict) }} {{ len(inputs.verdict.content) }} {{ inputs.verdict.content.length }}",
                "{{ inputs.verdict.content contains 'bug' }} {{ !inputs.verdict.content }}",
                "{{#if inputs.verdict}}Fix what it found.{{/if}}",
                "{{#each inputs as file}}ignored{{/each}}",
                // A loop over `inputs` gives pairs of a name and a file.
                "{{#each inputs as file}}{{ file.content }}{{/each}}",
                "{{#each inputs as file}}{{ file[0] }}{{/each}}",
                "{{#each vars.xs as inputs}}{{ inputs.verdict.content }}{{/each}}",
                "{{ 'See ' + inputs.verdict }}",
                "{{ inputs.verdict.body }} {{ inputs.verdict.path || 'x' }} {{ keys(inputs) }}",
                "{{ pluck(values(inputs), 'path') }}",
            ] {
                assert_eq!(told_of(prompt, listed()), (vec![unseen()], vec![]), "{prompt}");
            }
        }

        #[test]
        fn only_warns_when_the_text_cannot_tell() {
            let warning = issue(
                "graph.nodes.use.inputs[0]",
                "this check cannot tell whether the agent sees this file: if it always needs it, put {{ inputs['verdict'].content }} in the prompt, outside any condition",
            );
            for prompt in [
                "{{#if vars.x}}{{ inputs.verdict.content }}{{/if}}",
                "{{#if inputs.verdict.data.blocked}}{{ inputs.verdict.content }}{{/if}}",
                "{{#if inputs.verdict}}{{else}}{{ inputs.verdict.content }}{{/if}}",
                "{{#each vars.xs as x}}{{ inputs.verdict.content }}{{/each}}",
                "{{#each values(inputs) as file}}{{#if vars.x}}{{ file.content }}{{/if}}{{/each}}",
                "{{#each [inputs.verdict] as file}}{{ file.content }}{{/each}}",
                "{{ inputs[vars.which].content }}",
                "{{ inputs.verdict[vars.which] }}",
                "{{ vars.x ? inputs.verdict.content : '' }}",
                "{{ vars.x || inputs.verdict.content }}",
                "{{ default(vars.x, inputs.verdict.content) }}",
                "{{ inputs.verdict.data.score * 100 }}",
                "{{ first(values(inputs)).content }}",
                "{{> shared/findings }}",
            ] {
                assert_eq!(told_of(prompt, listed()), (vec![], vec![warning.clone()]), "{prompt}");
            }
        }

        #[test]
        fn tells_the_latest_of_a_kind_from_the_others_of_that_kind() {
            let found = |prompt: &str, more: Value| {
                let second = verdict(json!({ "name": "second", "path": ".orrery/work/second.md" }));
                let used = with(with(agent(), json!({ "prompt": prompt })), more);
                let (errors, warnings) = told(line(
                    json!({ "look": verdict(json!({})), "second": second, "use": used }),
                ));
                let paths: Vec<_> = warnings.into_iter().map(|issue| issue.path).collect();
                (errors, paths)
            };
            let both = || json!({ "inputs": [{ "name": "verdict" }, { "name": "second" }] });
            let latest = "{{ artifactsByKind.decision.content }}";
            let at = |i: usize| format!("graph.nodes.use.inputs[{i}]");
            assert_eq!(found(latest, both()), (vec![], vec![at(0), at(1)]));
            let one = format!("{latest}{{{{ inputs.second.content }}}}");
            assert_eq!(found(&one, both()), (vec![], vec![at(0)]));
            // An input by its kind is the latest one too.
            let by_kind = json!({ "inputs": [{ "kind": "decision" }] });
            assert_eq!(found(latest, by_kind), (vec![], vec![]));
        }

        #[test]
        fn is_read_in_a_bounded_time_however_the_prompt_is_written() {
            let nest = |open: &str, close: &str| format!("{}{{{{ i }}}}{}", open.repeat(300), close.repeat(300));
            for prompt in [
                format!(
                    "{{{{#each values(inputs) as i}}}}{}{{{{/each}}}}",
                    nest("{{#each [i, i] as i}}", "{{/each}}")
                ),
                nest("{{#if inputs.verdict}}", "{{/if}}"),
                format!("{{{{ 1{} + inputs.verdict.content }}}}", " + 1".repeat(3_000)),
            ] {
                assert_eq!(used(&prompt, listed()), [], "{}", &prompt[..50]);
            }
        }

        #[test]
        fn is_told_when_the_prompt_shows_one_the_step_does_not_list() {
            let message = "inputs['verdict'] is empty here: list the file under 'inputs' of this step";
            let empty = issue("graph.nodes.use.prompt", message);
            let verdict = "{{ inputs.verdict.content }}";
            assert_eq!(used(verdict, json!({})), std::slice::from_ref(&empty));
            let aliased = json!({ "inputs": [{ "name": "verdict", "as": "why" }] });
            let both = format!("{verdict}{{{{ inputs.why.content }}}}");
            assert_eq!(used(&both, aliased), [empty]);
        }

        #[test]
        fn is_told_for_a_decision_an_agent_makes_and_in_a_nested_graph() {
            let ask = with(
                json!({ "kind": "agent", "agent": "claude", "prompt": "Which?" }),
                listed(),
            );
            let body = line(json!({ "use": with(agent(), listed()) }));
            let graph = line(json!({
                "look": verdict(json!({})),
                "ask": { "type": "decision", "options": ["a", "b"], "source": ask },
                "again": until(json!({ "graph": body })),
            }));
            assert_eq!(
                paths(graph),
                [
                    "graph.nodes.ask.source.inputs[0]",
                    "graph.nodes.again.body.graph.nodes.use.inputs[0]",
                ]
            );
        }

        #[test]
        fn tells_a_path_from_a_longer_one_and_from_a_file_of_the_steps_own() {
            let at = |path: &str, prompt: &str, more: Value| {
                let used = with(with(agent(), json!({ "prompt": prompt })), more);
                errors(line(json!({ "look": verdict(json!({ "path": path })), "use": used })))
            };
            // The workspace may have a file of its own there, so this only warns.
            let warned = |path: &str, prompt: &str| {
                let used = with(agent(), json!({ "prompt": prompt }));
                told(line(json!({ "look": verdict(json!({ "path": path })), "use": used })))
            };
            let other = |path: &str| (vec![], vec![by_path(path, "if the prompt means that file, ")]);
            assert_eq!(warned("out/verdict.md", "See out/verdict.md."), other("out/verdict.md"));
            assert_eq!(warned("./verdict.md", "See `verdict.md`"), other("verdict.md"));
            for prompt in [
                format!("See /home/me/app/{HIDDEN}"),
                format!("({HIDDEN})"),
                format!("a{HIDDEN} {HIDDEN}, then"),
            ] {
                assert_eq!(at(HIDDEN, &prompt, json!({})), [by_path(HIDDEN, "")], "{prompt}");
            }
            let longer = format!("See a{HIDDEN}, {HIDDEN}x and {HIDDEN}.bak and {HIDDEN}/x");
            for (path, prompt) in [
                (HIDDEN, longer.as_str()),
                ("verdict.md", "See docs/verdict.md and my-verdict.md"),
                ("verdict", "Give your verdict"),
            ] {
                assert_eq!(warned(path, prompt), (vec![], vec![]), "{prompt}");
            }
            // Told where to write its own, as a second round of the same work is.
            let own = json!({ "produces": [{ "kind": "decision", "name": "second", "path": HIDDEN }] });
            assert_eq!(at(HIDDEN, &format!("Write {HIDDEN}"), own), []);
        }

        #[test]
        fn is_told_in_few_words_and_not_for_a_template_whose_text_is_not_read() {
            let long = "é😀".repeat(5_000);
            let made = verdict(json!({ "name": long, "path": format!(".orrery/{long}") }));
            let used = with(agent(), json!({ "inputs": [{ "name": long }] }));
            let found = errors(line(json!({ "a": made, "b": used })));
            assert_eq!(found.len(), 1);
            assert!(found[0].message.chars().count() < 200);
            let template = with(
                json!({ "type": "agent", "agent": "claude", "template": "sdlc/review" }),
                listed(),
            );
            assert_eq!(errors(line(json!({ "look": verdict(json!({})), "use": template }))), []);
        }
    }

    mod a_file_no_step_makes {
        use pretty_assertions::assert_eq;

        use super::*;

        fn needs(name: &str) -> Value {
            let prompt = format!("Use this:\n{{{{ inputs['{name}'].content }}}}");
            with(agent(), json!({ "prompt": prompt, "inputs": [{ "name": name }] }))
        }

        fn makes(file: Value) -> Value {
            let file = with(json!({ "kind": "generic", "path": "out/x.md" }), file);
            with(agent(), json!({ "produces": [file] }))
        }

        // What Claude Haiku 5.5 wrote for the #2447 request: the run stopped at `check`.
        #[test]
        fn is_told_with_the_names_there_are() {
            let summarize = makes(json!({ "name": "summary" }));
            assert_eq!(
                errors(line(json!({ "summarize": summarize, "check": needs("summary.md") }))),
                [issue(
                    "graph.nodes.check.inputs[0]",
                    "needs a file named 'summary.md', but the files this graph's steps make are named 'summary'",
                )]
            );
            assert_eq!(
                errors(line(json!({ "check": needs("notes") })))[0].message,
                "needs a file named 'notes', but no step of this graph makes a file"
            );
        }

        #[test]
        fn is_told_for_a_decision_and_inside_a_nested_graph() {
            let pick = |source: Value| json!({ "type": "decision", "options": ["a", "b"], "source": source });
            let ask = json!({ "kind": "agent", "agent": "claude", "prompt": "Which?", "inputs": [{ "name": "y" }] });
            let graph = line(json!({
                "read": pick(json!({ "kind": "artifact", "artifact": "verdict", "field": "ok" })),
                "ask": pick(ask),
                "again": until(json!({ "graph": line(json!({ "a": needs("x") })) })),
            }));
            assert_eq!(
                paths(graph),
                [
                    "graph.nodes.read.source.artifact",
                    "graph.nodes.ask.source.inputs[0]",
                    "graph.nodes.again.body.graph.nodes.a.inputs[0]",
                ]
            );
        }

        #[test]
        fn is_told_for_an_input_by_kind_and_for_a_decision_matrix() {
            let matrix = |more: Value| {
                let source = with(json!({ "kind": "matrix" }), more);
                json!({ "type": "decision", "options": ["a", "b"], "source": source })
            };
            let scores = || matrix(json!({ "artifact": "scores" }));
            let review = || {
                let prompt = "{{ artifactsByKind.review.content }}";
                with(agent(), json!({ "prompt": prompt, "inputs": [{ "kind": "review" }] }))
            };
            let graph = line(json!({
                "make": makes(json!({ "name": "summary" })),
                "review": review(),
                "scores": scores(),
                "pick": matrix(json!({})),
            }));
            assert_eq!(
                errors(graph),
                [
                    issue(
                        "graph.nodes.review.inputs[0]",
                        "needs a file of kind 'review', but the files this graph's steps make are of kind 'generic'",
                    ),
                    issue(
                        "graph.nodes.scores.source.artifact",
                        "needs a file named 'scores', but the files this graph's steps make are named 'summary'",
                    ),
                    issue(
                        "graph.nodes.pick.source.artifact",
                        "needs a file named 'decisionMatrix' or of kind 'decision-matrix', but the files this graph's steps make are named 'summary'",
                    ),
                ]
            );
            let made = |kind: &str, name: &str| makes(json!({ "kind": kind, "name": name }));
            for steps in [
                json!({ "a": made("review", "verdict"), "b": review() }),
                json!({ "a": made("generic", "scores"), "b": scores() }),
                json!({ "a": made("scores", "x"), "b": scores() }),
                json!({ "a": made("decision-matrix", "x"), "b": matrix(json!({})) }),
                json!({ "a": made("generic", "decisionMatrix"), "b": matrix(json!({})) }),
            ] {
                assert_eq!(errors(line(steps)), []);
            }
        }

        #[test]
        fn is_told_in_few_words_however_long_and_many_the_names_are() {
            let long = "é😀".repeat(5_000);
            let names = std::iter::once(long.clone()).chain((0..11).map(|i| format!("f{i}")));
            let produces: Vec<_> = names
                .map(|name| json!({ "kind": "generic", "name": name, "path": "out/x.md" }))
                .collect();
            let wanted = std::iter::once(format!("{long}!")).chain((1..49).map(|i| format!("n{i}")));
            let inputs: Vec<_> = wanted.map(|name| json!({ "name": name })).collect();
            let found = errors(line(json!({
                "make": with(agent(), json!({ "produces": produces })),
                "use": with(agent(), json!({ "inputs": inputs })),
            })));
            assert_eq!(found.len(), 49);
            let short = format!("'{}…'", "é😀".repeat(20));
            assert_eq!(
                found[0].message,
                format!(
                    "needs a file named {short}, but the files this graph's steps make are named {short}, 'f0', 'f1', 'f2', 'f3', 'f4', 'f5', 'f6' and 4 more"
                )
            );
            assert!(found.iter().map(|issue| issue.message.len()).sum::<usize>() < 20_000);
        }

        #[test]
        fn is_not_told_where_the_run_can_find_one_or_can_do_without() {
            let x = || makes(json!({ "name": "x" }));
            let by_kind = json!({
                "type": "decision", "options": ["a", "b"],
                "source": { "kind": "artifact", "artifact": "generic", "field": "ok" },
            });
            let output = with(agent(), json!({ "output": { "schema": { "type": "object" } } }));
            let without = with(needs("x"), json!({ "inputs": [{ "name": "x", "required": false }] }));
            for steps in [
                json!({ "a": x(), "b": needs("x") }),
                // Without a name, a file is named after its kind; an output, after its step.
                json!({ "a": makes(json!({})), "b": needs("generic") }),
                json!({ "a": output, "b": needs("a") }),
                json!({ "a": x(), "b": by_kind }),
                // The review a loop's first round does not have yet.
                json!({ "a": without }),
                // A published workflow may make it.
                json!({ "a": { "type": "subworkflow", "workflow": "test-suite" }, "b": needs("x") }),
            ] {
                assert_eq!(errors(line(steps)), []);
            }
        }
    }

    #[test]
    fn gives_a_problem_inside_nested_graphs_the_path_it_has_in_the_arguments() {
        let inner = with(
            line(json!({ "body": with(agent(), json!({ "agent": "nobody" })) })),
            json!({ "edges": [{ "from": "start", "to": "gone" }] }),
        );
        let fan = line(json!({ "p": { "type": "parallel", "branches": { "a": { "graph": inner } } } }));
        let found = paths(line(json!({ "nodes": until(json!({ "graph": fan })) })));
        let at = "graph.nodes.nodes.body.graph.nodes.p.branches.a.graph";
        for path in [format!("{at}.edges[0]"), format!("{at}.nodes.body.agent")] {
            assert!(found.contains(&path), "{path}: {found:?}");
        }
    }

    #[test]
    fn lists_no_more_than_its_limit_and_says_how_many_it_left_out() {
        let nobody = with(agent(), json!({ "agent": "nobody" }));
        let steps: Value = (0..60).map(|i| (format!("s{i}"), nobody.clone())).collect();
        let found = errors(line(steps));
        assert_eq!(found.len() as i64, ONE_OFF_MAX_ISSUES);
        assert_eq!(found.last(), Some(&issue("graph", "11 more issues are not listed")));
    }

    #[test]
    fn refuses_arguments_too_large_or_too_deep_to_approve() {
        let long = with(agent(), json!({ "prompt": "é".repeat(40_000) }));
        let found = errors(line(json!({ "build": long })));
        assert!(found[0].message.contains("over the 65536"), "{found:?}");

        let mut deep = json!(1);
        for _ in 0..20_000 {
            deep = Value::Array(vec![deep]);
        }
        let mut args = args(line(json!({ "s": { "type": "set", "vars": {} } })), json!({}));
        args.graph["nodes"]["s"]["vars"]["deep"] = deep;
        let found = check_one_off_workflow(&args, &context(published())).validation.errors;
        assert!(found[0].message.contains("nests deeper"), "{found:?}");
        // Taken apart from the outside: dropping it as it is would go as deep as it does.
        let mut deep = args.graph["nodes"]["s"]["vars"]["deep"].take();
        while let Value::Array(mut items) = deep {
            deep = items.pop().unwrap_or_default();
        }
    }

    #[test]
    fn does_not_change_what_it_was_given() {
        let graph = line(json!({ "l": until(json!({ "graph": line(json!({ "a": agent() })) })) }));
        let args = args(graph, json!({}));
        let before = args.clone();
        assert!(check_one_off_workflow(&args, &context(published())).validation.ok);
        assert_eq!(args, before);
    }

    /// Where the TypeScript throws: its schema looks for hooks in a nested graph that is none.
    #[test]
    fn answers_in_words_for_a_body_that_holds_no_graph() {
        let either = "must be either { graph: { start, nodes, edges } } or { workflow: '<published workflow id>' }";
        let object = "'graph' must be an object with start, nodes and edges";
        let at = "graph.nodes.l.body";
        for (body, expected) in [
            (json!(5), vec![issue(at, either)]),
            (json!(null), vec![issue(at, either)]),
            (json!({ "graph": null }), vec![issue(at, object)]),
            (json!({ "graph": "x" }), vec![issue(at, object)]),
            (
                json!({ "graph": {} }),
                vec![
                    issue("graph.nodes.l.body.graph.start", "must name the start step"),
                    issue(
                        "graph.nodes.l.body.graph.nodes",
                        "must be an object of step ids to steps",
                    ),
                ],
            ),
        ] {
            assert_eq!(errors(line(json!({ "l": until(body) }))), expected);
        }
    }
}

#[test]
fn lists_every_prompt_and_published_workflow_in_a_graph_by_the_paths_its_issues_use() {
    let checked = valid(line(json!({
        "l": until(json!({ "graph": line(json!({ "a": agent() })) })),
        "p": { "type": "parallel", "branches": { "b": { "workflow": "test-suite" } } },
        "d": {
            "type": "decision",
            "source": { "kind": "agent", "agent": "claude", "prompt": "?" },
            "options": ["a"],
        },
        "s": { "type": "subworkflow", "workflow": "test-suite" },
    })));
    let parts = json::to_value(&one_off_parts(&checked.graph, "graph"));
    let kinds = parts.as_array().unwrap().iter();
    let kinds: Vec<_> = kinds
        .map(|part| (part["kind"].as_str().unwrap(), part["path"].as_str().unwrap()))
        .collect();
    assert_eq!(
        kinds,
        [
            ("agent", "graph.nodes.l.body.graph.nodes.a"),
            ("workflow", "graph.nodes.p.branches.b"),
            ("agent", "graph.nodes.d.source"),
            ("workflow", "graph.nodes.s.workflow"),
        ]
    );
}

mod the_questions_in_a_graph {
    use pretty_assertions::assert_eq;

    use super::*;

    /// Where each question is, its step, and when it answers itself with what.
    fn questions(steps: Value) -> Vec<(String, String, Option<(String, String)>)> {
        let parts = one_off_parts(&valid(line(steps)).graph, "graph");
        let question = |part| match part {
            OneOffPart::Question {
                path,
                node_id,
                automatic,
            } => Some((
                path,
                node_id,
                automatic.map(|automatic| (automatic.when, automatic.option)),
            )),
            _ => None,
        };
        parts.into_iter().filter_map(question).collect()
    }

    #[test]
    fn says_which_only_a_person_answers_and_when_a_gate_answers_itself_and_with_what() {
        let gate = |more: Value| with(json!({ "type": "gate", "question": "Go on?" }), more);
        let found = questions(json!({
            "person": gate(json!({})),
            "first": gate(json!({ "autoApproveWhen": "vars.quick" })),
            "named": gate(json!({ "autoApproveWhen": "vars.quick", "autoOption": "reject" })),
            "human": { "type": "decision", "source": { "kind": "human", "question": "Which?" }, "options": ["a"] },
            "computed": { "type": "decision", "source": { "kind": "expression", "expr": "'a'" }, "options": ["a"] },
        }));
        let when_quick = |option: &str| Some(("vars.quick".to_owned(), option.to_owned()));
        let found: Vec<_> = found
            .iter()
            .map(|(_, id, automatic)| (&**id, automatic.clone()))
            .collect();
        assert_eq!(
            found,
            [
                ("person", None),
                ("first", when_quick("approve")),
                ("named", when_quick("reject")),
                ("human", None),
            ]
        );
    }

    #[test]
    fn finds_a_gate_that_answers_itself_inside_a_nested_graph() {
        let ask = json!({ "type": "gate", "question": "?", "autoApproveWhen": "true" });
        let found = questions(json!({ "l": until(json!({ "graph": line(json!({ "ask": ask })) })) }));
        let automatic = Some(("true".to_owned(), "approve".to_owned()));
        assert_eq!(
            found,
            [(
                "graph.nodes.l.body.graph.nodes.ask".to_owned(),
                "ask".to_owned(),
                automatic
            )]
        );
    }
}

mod the_published_workflows_a_graph_can_reach {
    use orrery_core::workflow::{OneOffAutomatic, OneOffExtra};
    use pretty_assertions::assert_eq;

    use super::*;

    fn runs(workflow: &str) -> Value {
        line(json!({ "go": { "type": "subworkflow", "workflow": workflow } }))
    }

    fn reach(workflow: &str) -> Vec<OneOffReached> {
        let context = context(published());
        one_off_reach(&valid(runs(workflow)).graph, &*context.workflow).reached
    }

    #[test]
    fn lists_them_once_each_through_one_another_and_round_a_circle() {
        let ids = |workflow: &str| -> Vec<String> {
            reach(workflow)
                .iter()
                .map(|found| found.definition.id.clone())
                .collect()
        };
        assert_eq!(ids("outer"), ["outer", "inner"]);
        assert_eq!(ids("inner"), ["inner", "outer"]);
        assert_eq!(ids("literal"), ["literal", "inner", "outer"]);
    }

    #[test]
    fn says_what_each_may_do_that_a_one_off_graph_may_not_at_any_depth() {
        let found = reach("outer");
        assert_eq!(found[0].extras, []);
        let extra = |at: &str, what: &str| OneOffExtra {
            path: format!("workflow(inner).{at}"),
            what: what.to_owned(),
        };
        assert_eq!(
            found[1].extras,
            [
                extra("hooks", "hooks"),
                extra("inputSchema.fields.token.type", "secretInput"),
                extra("nodes.build.branches.b.graph.nodes.run.command", "command"),
                extra("nodes.deploy", "plugin"),
                extra("nodes.secret.secretEnv", "secretEnv"),
            ]
        );
    }

    #[test]
    fn says_which_of_their_gates_answer_themselves() {
        let found = reach("outer").remove(1);
        let questions = found.parts.into_iter();
        let questions: Vec<_> = questions
            .filter(|part| matches!(part, OneOffPart::Question { .. }))
            .collect();
        assert_eq!(
            questions,
            [OneOffPart::Question {
                path: "workflow(inner).nodes.ask".to_owned(),
                node_id: "ask".to_owned(),
                automatic: Some(OneOffAutomatic {
                    when: "vars.quick".to_owned(),
                    option: "approve".to_owned(),
                }),
            }]
        );
    }

    #[test]
    fn refuses_a_graph_whose_published_workflows_cannot_all_be_listed_however_far_down() {
        let why = "workflow(chooser).nodes.each.forEach.workflow chooses a workflow while it runs";
        for id in ["chooser", "to-chooser"] {
            let found = errors(runs(id));
            assert_eq!(path_of(found.clone()), ["graph.nodes.go.workflow"]);
            assert!(found[0].message.contains(why), "{found:?}");
        }
        assert_eq!(
            errors(runs("broken")),
            [issue(
                "graph.nodes.go.workflow",
                "workflow(broken).nodes.go.workflow names unknown workflow 'gone'"
            )]
        );
    }

    /// Following them takes no more of the stack for each: a configuration may hold any number.
    #[test]
    fn follows_a_long_chain() {
        let publish = |i: usize| {
            let id = format!("w{i}");
            let next = json!({ "type": "subworkflow", "workflow": format!("w{}", i + 1) });
            let raw = json!({ "id": id, "name": id, "start": "s", "nodes": { "s": next } });
            (id, Arc::new(WorkflowDefinition::parse(&raw).unwrap()))
        };
        let chain: Published = (0..2_000).map(publish).collect();
        let found = one_off_reach(&*chain["w0"], &|id| chain.get(id).cloned());
        assert_eq!(found.reached.len(), 1_999);
        assert_eq!(
            found.problems,
            [issue(
                "graph.nodes.s.workflow",
                "workflow(w1999).nodes.s.workflow names unknown workflow 'w2000'"
            )]
        );
    }
}

mod the_contract {
    use orrery_model::features::FeatureContext;
    use orrery_model::one_off::one_off_workflows_enabled;
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn is_on_only_with_both_flags() {
        let on = |incubating: &str, experimental: &str| {
            let env = |name: &str| match name {
                "ORRERY_INCUBATING" => Some(incubating.to_owned()),
                "ORRERY_EXPERIMENTAL" => Some(experimental.to_owned()),
                _ => None,
            };
            one_off_workflows_enabled(&FeatureContext {
                env: Some(&env),
                opt_ins: Some(&Default::default()),
            })
        };
        assert!(on("one-off-workflows", "coordinator"));
        assert!(!on("one-off-workflows", ""));
        assert!(!on("", "coordinator"));
    }

    #[test]
    fn takes_a_task_of_one_visible_line_and_a_bounded_turn_limit() {
        let parses = |more: &Value| {
            let args = with(json!({ "task": "Tidy", "graph": {} }), more.clone());
            RunOneOffWorkflowArgs::parse(&args).is_ok()
        };
        assert!(parses(&json!({})));
        for more in [
            json!({ "task": "a\nb" }),
            json!({ "task": "a\u{202e}b" }),
            json!({ "maxTurns": 0 }),
            json!({ "maxTurns": 1001 }),
            json!({ "id": "x" }),
        ] {
            assert!(!parses(&more), "{more}");
        }
    }

    #[test]
    fn keeps_the_marker_and_the_turn_limit_on_a_run_and_its_summary() {
        let one_off = json!({ "task": "Tidy up", "graphRevision": format!("sha256:{}", "0".repeat(64)) });
        let more = json!({
            "workflowId": "orrery-one-off-1",
            "oneOff": one_off,
            "turnLimit": { "max": 30 },
        });
        let events = [Log::default().ev("run.created", created(json!({}), more))];
        let state = reduce_run(&events).unwrap();
        for run in [json::to_value(&state.run), json::to_value(&run_summary(&state))] {
            assert_eq!(run["oneOff"], one_off);
            assert_eq!(run["turnLimit"], json!({ "max": 30 }));
        }
        assert_eq!(reduce_run_summary(&events).unwrap(), run_summary(&state));
    }
}

/// The published workflows of the recorder.
fn recorded() -> Published {
    let read = |file: &str| {
        let file = format!("rust/vectors/core/{file}.yaml");
        parse_workflow_document(&repo_file(&file), &file).unwrap()
    };
    let mut all = vec![read("workflow-every")];
    for (id, more) in read("one-off-published").as_object().unwrap() {
        all.push(with(json!({ "id": id, "name": id }), more.clone()));
    }
    let definition = |raw: &Value| {
        let mut definition = WorkflowDefinition::parse(raw).unwrap();
        // Set here because the schema refuses hooks while their flag is off, as it is in this run.
        if definition.id == "inner" {
            definition.hooks = Some(Vec::new());
            definition.capabilities = Some(WorkflowCapabilityScope {
                hooks: true,
                ..Default::default()
            });
            let orrery_model::NodeDef::Custom(deploy) = &mut definition.nodes["deploy"] else {
                panic!("a plugin step")
            };
            deploy.hooks = Some(Vec::new());
        }
        (definition.id.clone(), Arc::new(definition))
    };
    all.iter().map(definition).collect()
}

#[derive(Deserialize)]
struct Long {
    at: Value,
    text: String,
    times: usize,
}

#[derive(Deserialize)]
struct Deep {
    at: Value,
    levels: usize,
}

/// A graph as the recorder makes it: a file, or a line of nothing, and what to change in it.
#[derive(Deserialize)]
struct Input {
    #[serde(flatten)]
    from: From,
    #[serde(default)]
    inputs: serde_json::Map<String, Value>,
    long: Option<Long>,
    deep: Option<Deep>,
}

fn arguments(input: Input, files: &mut Documents) -> CheckOneOffWorkflowArgs {
    let Input {
        mut from,
        inputs,
        long,
        deep,
    } = input;
    if from.file.is_none() {
        let line = line(json!({}));
        let start = line.as_object().unwrap().iter();
        let start = start.map(|(key, value)| vec![json!([key]), value.clone()]);
        from.edits.splice(0..0, start);
    }
    if let Some(Long { at, text, times }) = long {
        from.edits.push(vec![at, json!(text.repeat(times))]);
    }
    if let Some(Deep { at, levels }) = deep {
        let deep = (0..levels).fold(json!(1), |below, _| json!([below]));
        from.edits.push(vec![at, deep]);
    }
    args(files.document(&from), Value::Object(inputs))
}

fn input(case: &orrery_vectors::Case) -> Input {
    json::from_value(json::parse(&case.input).unwrap()).unwrap()
}

#[test]
fn says_of_a_graph_what_typescript_says() {
    let context = context(recorded());
    let mut files = Documents::default();
    orrery_vectors::load("core/one-off.check").check(|case| {
        let result = check_one_off_workflow(&arguments(input(case), &mut files), &context);
        let mut answer = json!({ "validation": result.validation });
        if let Some(CheckedOneOff { graph, revision, vars }) = result.checked {
            let definition = one_off_definition(&graph, "orrery-one-off-1", "Tidy up");
            answer["revision"] = json!(revision);
            answer["vars"] = Value::Object(vars);
            answer["stored"] = json!(workflow_revision(&definition));
        }
        Answer::Output(json::stringify(&answer))
    });
}

#[test]
fn names_the_parts_of_a_graph_that_typescript_names() {
    #[derive(Deserialize)]
    struct Of {
        published: Option<String>,
    }
    let published = recorded();
    let context = context(published.clone());
    let mut files = Documents::default();
    orrery_vectors::load("core/one-off.parts").check(|case| {
        let parts = match case.input::<Of>().published {
            Some(id) => one_off_parts(&*published[&id], &format!("workflow({id})")),
            None => {
                let result = check_one_off_workflow(&arguments(input(case), &mut files), &context);
                one_off_parts(&result.checked.expect("a valid graph").graph, "graph")
            }
        };
        Answer::Output(json::stringify(&parts))
    });
}

#[test]
fn knows_a_quoted_workflow_from_a_chosen_one_as_typescript_does() {
    orrery_vectors::load("core/one-off.chosen").check(|case| {
        let each = json!({ "type": "parallel", "forEach": { "items": "[1]", "workflow": case.input::<String>() } });
        let raw = json!({ "id": "a", "name": "a", "start": "each", "nodes": { "each": each } });
        let definition: WorkflowDefinition = WORKFLOW_DEFINITION_SCHEMA.read(&raw).unwrap();
        Answer::Output(json::stringify(&one_off_parts(&definition, "at")))
    });
}

#[test]
fn reaches_the_workflows_typescript_reaches() {
    let published = recorded();
    let context = context(published.clone());
    orrery_vectors::load("core/one-off.reach").check(|case| {
        let found = one_off_reach(&*published[&case.input::<String>()], &*context.workflow);
        let reached = found.reached.iter().map(
            |OneOffReached {
                 definition,
                 parts,
                 extras,
             }| {
                let parts: Vec<&str> = parts.iter().map(OneOffPart::path).collect();
                json!({ "id": definition.id, "parts": parts, "extras": extras })
            },
        );
        let reached: Vec<Value> = reached.collect();
        Answer::Output(json::stringify(
            &json!({ "reached": reached, "problems": found.problems }),
        ))
    });
}
