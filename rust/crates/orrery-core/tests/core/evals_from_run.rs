//! An eval case from a finished run (#2470): what is copied, what is only named, and what is refused.
//! Port of packages/core/test/evals-from-run-2470.test.ts, without the text of the case, which is the
//! CLI's alone. evals_vectors.rs compares made-up runs with what the TypeScript makes of them.

use std::sync::Arc;

use orrery_base::{ErrorCode, OrreryError};
use orrery_core::evals::{
    EvalCaseFromRun, EvalCaseSuite, EvalValidationContext, eval_case_from_run, parse_eval_suite, validate_eval_suite,
};
use orrery_core::workflow::parse_workflow;
use orrery_js::json::{stringify, to_value};
use orrery_model::{EvalGrader, EvalSuite, OrreryEvent, WorkflowDefinition};
use orrery_schema::Parse;
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const RUN: &str = "run_01JABCDEFGHJKMNPQRST5M579G";
const COMMIT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const WORKFLOW: &str = r#"
id: quick-review
name: Quick review
version: "3"
start: start
vars: { style: brief }
inputSchema:
  unknown: reject
  fields:
    diff: { type: string, required: true }
    depth: { type: integer, default: 2 }
    token: { type: string, sensitive: true }
    key: { type: secret, sensitive: true }
nodes:
  start: { type: start }
  review:
    type: agent
    agent: { role: reviewer }
    prompt: "Review {{ vars.diff }}"
    produces: [{ kind: review, path: review.md }]
  Verdict_Check:
    type: decision
    source: { kind: artifact, artifact: review, field: verdict }
    options: [approve, changes-requested]
    defaultOption: approve
  done: { type: end, outcome: success }
edges:
  - { from: start, to: review }
  - { from: review, to: Verdict_Check }
  - { from: Verdict_Check, to: done }
"#;

fn workflow() -> WorkflowDefinition {
    parse_workflow(WORKFLOW, "").unwrap()
}

/// The workflow with `text` in it put in another way.
fn workflow_with(text: &str, instead: &str) -> WorkflowDefinition {
    assert!(WORKFLOW.contains(text), "{text}");
    parse_workflow(&WORKFLOW.replace(text, instead), "").unwrap()
}

fn part(kind: &str, payload: Value) -> Value {
    json!({ "type": kind, "payload": payload })
}

fn decided_as(raw: Option<Value>, choice: &str, n: usize) -> Vec<Value> {
    let step = format!("step_{n}");
    let mut resolved = json!({ "stepRunId": step, "choice": choice, "source": "artifact:review.verdict" });
    if let Some(raw) = raw {
        resolved["raw"] = raw;
    }
    let scheduled = json!({ "stepRunId": step, "nodeId": "Verdict_Check", "nodeType": "decision", "attempt": 1 });
    vec![part("step.scheduled", scheduled), part("decision.resolved", resolved)]
}

fn decided(choice: &str) -> Vec<Value> {
    decided_as(Some(json!(choice)), choice, 1)
}

fn review(verdict: &str, version: usize) -> Value {
    let artifact = json!({
        "id": format!("art_{version}"),
        "kind": "review",
        "name": "review",
        "contentHash": "x",
        "size": 1,
        "version": version,
        "producedBy": { "runId": RUN },
        "data": { "verdict": verdict },
        "createdAt": format!("2026-12-25T00:00:0{version}.000Z"),
    });
    part(
        "artifact.recorded",
        json!({ "stepRunId": "step_review", "artifact": artifact }),
    )
}

fn completed() -> Value {
    part("run.completed", json!({ "outcome": "success" }))
}

struct Run {
    created: Value,
    parts: Vec<Value>,
    definition: WorkflowDefinition,
    suite: Option<EvalSuite>,
}

/// A run that `created` says more of, and that did nothing but end.
fn ran(created: Value) -> Run {
    let mut whole = json!({
        "workflowId": "quick-review",
        "workflowVersion": "3",
        "workspace": { "hostId": "local", "cwd": "/w", "rootProvisioning": { "runId": RUN, "baseCommit": COMMIT } },
        "vars": { "diff": "- if (x) y()", "depth": 2, "style": "brief" },
    });
    for (name, value) in created.as_object().unwrap() {
        whole[name.as_str()] = value.clone();
    }
    Run {
        created: whole,
        parts: vec![completed()],
        definition: workflow(),
        suite: None,
    }
}

fn run() -> Run {
    ran(json!({}))
}

impl Run {
    fn did(self, parts: impl IntoIterator<Item = Value>) -> Run {
        let parts = parts.into_iter().chain([completed()]).collect();
        Run { parts, ..self }
    }

    fn ended(self, end: Value) -> Run {
        Run {
            parts: vec![end],
            ..self
        }
    }

    fn of(self, definition: WorkflowDefinition) -> Run {
        Run { definition, ..self }
    }

    fn for_suite(self, suite: EvalSuite) -> Run {
        Run {
            suite: Some(suite),
            ..self
        }
    }

    fn try_make(self) -> Result<EvalCaseFromRun, OrreryError> {
        let parts = [part("run.created", self.created)].into_iter().chain(self.parts);
        let events = parts.enumerate().map(|(seq, mut part)| {
            part["id"] = json!(format!("evt_{seq}"));
            part["runId"] = json!(RUN);
            part["seq"] = json!(seq);
            part["at"] = json!("2026-12-25T00:00:00.000Z");
            OrreryEvent::parse(&part).unwrap()
        });
        let events: Vec<_> = events.collect();
        let suite = self.suite.map(|suite| EvalCaseSuite {
            cases: suite.cases,
            graders: suite.graders,
            workspace: suite.workspace,
        });
        eval_case_from_run(&events, &self.definition, suite.as_ref())
    }

    #[track_caller]
    fn make(self) -> EvalCaseFromRun {
        self.try_make().unwrap()
    }
}

fn suite_with(cases: Value, extra: Value) -> EvalSuite {
    let mut suite = json!({ "id": "s", "target": { "workflow": "quick-review" }, "cases": cases });
    for (name, value) in extra.as_object().unwrap() {
        suite[name.as_str()] = value.clone();
    }
    parse_eval_suite(&stringify(&suite), "s.json").unwrap()
}

/// The paths of what is wrong with a suite of this one case, and of what is warned of.
fn problems(made: &EvalCaseFromRun, definition: &WorkflowDefinition, extra: Value) -> [Vec<String>; 2] {
    let definition = Arc::new(definition.clone());
    let context = EvalValidationContext {
        workflow: Some(std::rc::Rc::new(move |_, _| Some(definition.clone()))),
        ..EvalValidationContext::default()
    };
    let suite = suite_with(json!([to_value(&made.case)]), extra);
    let result = validate_eval_suite(&suite, &context).unwrap();
    [result.errors, result.warnings].map(|issues| issues.into_iter().map(|issue| issue.path).collect())
}

fn vars(made: &EvalCaseFromRun) -> Value {
    to_value(&made.case.vars)
}

fn graders(made: &EvalCaseFromRun) -> Value {
    to_value(&made.case.graders)
}

fn noted(made: &EvalCaseFromRun, text: &str) -> bool {
    made.notes.iter().any(|note| note.contains(text))
}

mod a_case_from_a_run {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn is_valid_against_the_runs_workflow() {
        let parts = [vec![review("changes-requested", 1)], decided("changes-requested")];
        let made = run().did(parts.concat()).make();
        let verdict = json!({
            "id": "decision-verdict-check",
            "type": "field",
            "artifact": "review",
            "field": "verdict",
            "equals": "changes-requested",
        });
        let expected = json!({
            "id": "run-5m579g",
            "vars": { "diff": "- if (x) y()" },
            "graders": [{ "id": "outcome", "type": "outcome", "expect": "success" }, verdict],
        });
        assert_includes(&made.case, expected);
        assert_eq!(made.missing, []);
        assert_eq!(
            problems(&made, &workflow(), json!({})),
            [const { Vec::<String>::new() }; 2]
        );
    }

    #[test]
    fn marks_each_suggested_grader() {
        let made = run().make();
        assert_eq!(made.case.graders.len(), 1);
        for grader in graders(&made).as_array().unwrap() {
            let description = grader["description"].as_str().unwrap();
            assert!(description.starts_with("Suggested"), "{description}");
        }
    }

    #[test]
    fn copies_what_the_caller_gave_and_leaves_the_workflows_own_values_to_the_workflow() {
        // Without a record of who gave what, a value equal to the workflow's own is taken as its own.
        let made = ran(json!({ "vars": { "diff": "d", "depth": 5, "style": "brief" } })).make();
        assert_eq!(vars(&made), json!({ "diff": "d", "depth": 5 }));
        let input = |name: &str, source: &str| json!({ "name": name, "source": source, "value": "[REDACTED]" });
        let provenance = json!({
            "configGeneration": "g",
            "workflow": { "id": "quick-review", "version": "3", "revision": "r" },
            "inputs": [input("diff", "caller"), input("depth", "caller"), input("style", "workflow")],
            "selections": [],
        });
        let made = ran(json!({ "provenance": provenance })).make();
        assert_eq!(vars(&made), json!({ "diff": "- if (x) y()", "depth": 2 }));
    }

    #[test]
    fn takes_the_inputs_of_the_launch_not_what_a_step_set_later() {
        let later = part("vars.set", json!({ "vars": { "diff": "later", "more": 1 } }));
        assert_eq!(vars(&run().did([later]).make()), json!({ "diff": "- if (x) y()" }));
    }

    #[test]
    fn keeps_awkward_values_and_names_intact() {
        let given = json!({
            "diff": "a: b\n# not a comment\n  - x\n",
            "x\n- id: evil": "2026-01-01",
            "list": [null, true, "yes"],
        });
        let mut definition = workflow();
        definition.input_schema = None;
        let made = ran(json!({ "vars": given })).of(definition).make();
        assert_eq!(vars(&made), given);
    }
}

mod protected_inputs {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn are_named_with_no_value_in_any_output() {
        let given = json!({ "diff": "use [REDACTED] here", "token": "[REDACTED]", "key": "[REDACTED]" });
        let decision = decided_as(Some(json!("[REDACTED]")), "approve", 1);
        let parts = [vec![review("[REDACTED]", 1)], decision];
        let made = ran(json!({ "vars": given })).did(parts.concat()).make();
        assert_eq!(vars(&made), json!({}));
        let missing: Vec<(&str, &str)> = made.missing.iter().map(|m| (&*m.name, &*m.message)).collect();
        let [diff, token, key] = missing[..] else {
            panic!("{missing:?}")
        };
        assert!(
            diff.0 == "diff" && diff.1.contains("held a protected value"),
            "{diff:?}"
        );
        assert!(
            token.0 == "token" && token.1.contains("trials start without it"),
            "{token:?}"
        );
        assert!(
            key.0 == "key" && key.1.contains("the id of a configured secret"),
            "{key:?}"
        );
        assert!(!format!("{made:?}").contains("[REDACTED]"), "{made:?}");
    }

    #[test]
    fn are_not_taken_from_a_private_log() {
        let error = ran(json!({ "vars": { "diff": "d", "token": "hunter2" } }))
            .try_make()
            .unwrap_err();
        assert!(error.message().contains("public one"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"), "{error:?}");
    }

    #[test]
    fn say_so_when_a_workflow_that_requires_one_cannot_be_tested() {
        let field = "token: { type: string, sensitive: true";
        let definition = workflow_with(field, &format!("{field}, required: true"));
        let made = ran(json!({ "vars": { "diff": "d", "token": "[REDACTED]" } }));
        let made = made.of(definition.clone()).make();
        assert!(made.missing[0].message.contains("no trial can start"), "{made:?}");
        let [errors, _] = problems(&made, &definition, json!({}));
        assert_eq!(errors, ["cases.0.vars.token"]);
    }
}

mod suggested_graders {
    use pretty_assertions::assert_eq;

    use super::*;

    /// What each grader of a field wants of it.
    fn equals(run: Run) -> Vec<Value> {
        let made = run.make();
        let of_fields = made.case.graders.iter().filter_map(|grader| match grader {
            EvalGrader::Field(grader) => Some(to_value(grader)["equals"].clone()),
            _ => None,
        });
        of_fields.collect()
    }

    #[test]
    fn use_the_last_decision_and_keep_the_values_own_type() {
        let both = [
            decided("changes-requested"),
            decided_as(Some(json!("approve")), "approve", 2),
        ];
        assert_eq!(equals(run().did(both.concat())), [json!("approve")]);
        let definition = workflow_with(
            "options: [approve, changes-requested]\n    defaultOption: approve",
            "options: [\"true\"]",
        );
        let answered = run().did(decided_as(Some(json!(true)), "true", 1)).of(definition);
        assert_eq!(equals(answered), [json!(true)]);
    }

    #[test]
    fn leave_out_a_default_and_a_field_that_changed_after_the_decision() {
        let none: [Value; 0] = [];
        assert_eq!(equals(run().did(decided_as(None, "approve", 1))), none);
        assert_eq!(equals(run().did(decided_as(Some(json!("maybe")), "approve", 1))), none);
        let changed = [
            vec![review("changes-requested", 1)],
            decided("changes-requested"),
            vec![review("approve", 2)],
        ];
        assert_eq!(equals(run().did(changed.concat())), none);
    }

    #[test]
    fn leave_the_outcome_out_for_a_run_that_did_not_complete_and_say_a_grader_is_needed_before_it_can_run() {
        let failed = json!({ "error": { "code": "X", "message": "boom" } });
        for end in [part("run.failed", failed), part("run.cancelled", json!({}))] {
            let made = run().ended(end.clone()).make();
            assert_eq!(made.case.graders, []);
            assert!(noted(&made, "so no check of its outcome"), "{made:?}");
            assert!(noted(&made, "Add a required grader"), "{made:?}");
            assert_eq!(problems(&made, &workflow(), json!({}))[0], ["cases.0.graders"]);

            // A suite that has one is enough, and then nothing is asked for.
            let graders = json!({ "graders": [{ "id": "finished", "type": "outcome" }] });
            let suite = suite_with(json!([{ "id": "a" }]), graders.clone());
            let fitted = run().ended(end).for_suite(suite).make();
            assert!(!noted(&fitted, "Add a required grader"), "{fitted:?}");
            assert_eq!(problems(&fitted, &workflow(), graders)[0], Vec::<String>::new());
        }
    }

    #[test]
    fn leave_out_what_the_suite_already_checks_and_avoid_its_ids() {
        let own = json!([{ "id": "o", "type": "outcome" }, { "id": "decision-verdict-check", "type": "outcome" }]);
        let suite = suite_with(json!([{ "id": "run-5m579g" }]), json!({ "graders": own }));
        let made = run().did(decided("approve")).for_suite(suite).make();
        assert_eq!(made.case.id, "run-5m579g-2");
        let ids: Vec<&str> = made.case.graders.iter().map(EvalGrader::id).collect();
        assert_eq!(ids, ["decision-verdict-check-2"]);
    }
}

mod where_the_run_started {
    use pretty_assertions::assert_eq;

    use super::*;

    fn from(name: Option<&str>) -> Run {
        let mut root = json!({ "runId": RUN, "baseCommit": COMMIT });
        if let Some(name) = name {
            root["ref"] = json!(name);
        }
        ran(json!({ "workspace": { "hostId": "local", "cwd": "/w", "rootProvisioning": root } }))
    }

    #[test]
    fn copies_a_branch_or_tag_and_names_the_commit_a_case_cannot_hold() {
        // A tag is no proof either: it may have been moved since.
        for name in ["refs/heads/main", "refs/tags/v1"] {
            let made = from(Some(name)).make();
            assert_eq!(made.case.git_ref.as_deref(), Some(name));
            assert!(noted(&made, COMMIT), "{made:?}");
            assert!(noted(&made, &format!("Check that {name} still names it")), "{made:?}");
        }
        assert_eq!(from(None).make().case.git_ref, None);
    }

    #[test]
    fn gives_a_shared_suite_no_branch_which_it_would_refuse() {
        let suite = suite_with(json!([{ "id": "a" }]), json!({ "workspace": "shared" }));
        let made = from(Some("refs/heads/main")).for_suite(suite).make();
        assert_eq!(made.case.git_ref, None);
    }

    #[test]
    fn says_when_the_run_recorded_no_commit() {
        let made = ran(json!({ "workspace": { "hostId": "local", "cwd": "/w" } })).make();
        assert!(noted(&made, "did not record the commit"), "{made:?}");
    }
}

#[test]
fn refuses_runs_no_case_can_be_made_from() {
    let origin = json!({
        "workspaceId": "0b0e7a3c-1111-4222-8333-444455556666",
        "runId": "run_01JABCDEFGHJKMNPQRSTVWXYZ0",
    });
    let dry_run = json!({ "definitionRevision": "r", "fixtures": "f", "capabilities": "c" });
    for (name, created, end, reason) in [
        ("a dry run", json!({ "dryRun": dry_run }), completed(), "dry-run"),
        ("a delegated run", json!({ "origin": origin }), completed(), "child-run"),
        (
            "a child run",
            json!({ "parentRunId": "run_parent" }),
            completed(),
            "child-run",
        ),
        ("a running run", json!({}), part("run.started", json!({})), "unfinished"),
        ("a paused run", json!({}), part("run.paused", json!({})), "unfinished"),
        (
            "another version's definition",
            json!({ "workflowVersion": "2" }),
            completed(),
            "definition",
        ),
    ] {
        let error = ran(created).ended(end).try_make().expect_err(name);
        assert_eq!(error.code(), &ErrorCode::RunState, "{name}");
        assert_eq!(error.details().unwrap()["reason"], json!(reason), "{name}");
    }
}
