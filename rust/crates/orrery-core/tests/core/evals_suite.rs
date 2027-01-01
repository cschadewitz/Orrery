//! Eval suites (#2464): the file format, what is checked, the trials planned, and what a trial counts
//! as. Port of packages/core/test/evals-suite-2464.test.ts.

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use orrery_base::{ErrorCode, OrreryError};
use orrery_core::evals::{
    EvalValidationContext, eval_suite_revision, eval_trial_verdict, load_eval_suites, parse_eval_suite,
    plan_eval_trials, validate_eval_suite,
};
use orrery_core::ids::{IdPrefix, new_id};
use orrery_core::workflow::parse_workflow;

use orrery_js::json::{self, to_value};
use orrery_js::regexp::RegExp;
use orrery_model::evals::{EvalTrialState, EvalTrialVerdict};
use orrery_model::workflow::ValidationIssue;
use orrery_model::{
    AgentSelector, EVAL_EVENT_SCHEMA, EXPERIMENT_ID_SCHEMA, EvalEvent, EvalGrade, EvalGrader, EvalSuite,
    EvalTrialOutcome, EvalTrialPlan, EvalTrialStatus, WorkflowDefinition,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use crate::support::TempTree;

const EXAMPLE: &str = r#"
id: review-finds-bugs
name: Review finds planted bugs
target: { workflow: quick-review }
cases:
  - id: missing-null-check
    vars: { diff: "- if (x) y()" }
    graders:
      - { id: finds-it, type: text, artifact: review, contains: "null" }
  - id: clean-change
    vars: { diff: "+ // a comment" }
variants:
  - { id: baseline }
  - { id: strict, overrides: { templatePack: strict } }
  - { id: haiku, overrides: { model: claude-haiku-5-5 } }
repeats: 5
graders:
  - { id: finished, type: outcome }
  - { id: verdict, type: field, artifact: review, field: verdict, equals: changes-requested }
answers: { ship-gate: approve }
limits: { concurrency: 2, trialTimeoutMs: 900000, maxCostUsd: 10 }
"#;

const WORKFLOW: &str = r#"
id: quick-review
name: Quick review
start: start
inputSchema:
  fields:
    diff: { type: string, required: true }
    token: { type: string, sensitive: true }
    key: { type: secret }
nodes:
  start: { type: start }
  review:
    type: agent
    agent: { role: reviewer }
    prompt: "Review {{ vars.diff }}"
    produces: [{ kind: review, path: review.md }]
  ship-gate: { type: gate, question: "Ship it?" }
  done: { type: end, outcome: success }
edges:
  - { from: start, to: review }
  - { from: review, to: ship-gate }
  - { from: ship-gate, to: done }
"#;

fn context() -> EvalValidationContext<'static> {
    let workflow = Arc::new(parse_workflow(WORKFLOW, "test").expect("a workflow"));
    EvalValidationContext {
        workflow: Some(Rc::new(move |id, version| {
            (id == "quick-review" && version.is_none_or(|version| version == "1")).then(|| workflow.clone())
        })),
        has_template_pack: Some(Rc::new(|pack| pack == "strict")),
        has_template: Some(Rc::new(|id| id == "sdlc/review")),
        has_agent: Some(Rc::new(
            |selector| matches!(selector, AgentSelector::Id(selector) if selector.id == "claude"),
        )),
        templates: None,
    }
}

fn parsed(text: &str) -> EvalSuite {
    parse_eval_suite(text, "eval suite").expect("a suite")
}

/// The example after `change`, which the format's own checks do not see again.
fn suite(change: impl FnOnce(&mut Value)) -> EvalSuite {
    let mut whole = to_value(&parsed(EXAMPLE));
    change(&mut whole);
    json::from_value(whole).expect("a suite")
}

fn issues_of(text: &str) -> Vec<(String, String)> {
    let error = parse_eval_suite(text, "eval suite").expect_err("the suite was accepted");
    issues_in(&error)
}

fn issues_in(error: &OrreryError) -> Vec<(String, String)> {
    assert_eq!(*error.code(), ErrorCode::EvalInvalid);
    let details = error.details().expect("details");
    let issues = details["issues"].as_array().expect("issues").iter();
    let text = |issue: &Value, key: &str| issue[key].as_str().unwrap_or_default().to_owned();
    issues
        .map(|issue| (text(issue, "path"), text(issue, "message")))
        .collect()
}

fn paths(issues: &[ValidationIssue]) -> Vec<&str> {
    issues.iter().map(|issue| issue.path.as_str()).collect()
}

fn matches(pattern: &str, text: &str) -> bool {
    RegExp::new(pattern, "").expect("a pattern").test(text)
}

mod the_suite_format {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn reads_the_example_and_it_is_valid_against_its_workspace() {
        let result = validate_eval_suite(&parsed(EXAMPLE), &context()).expect("checked");
        assert_eq!(to_value(&result), json!({ "ok": true, "errors": [], "warnings": [] }));
    }

    #[test]
    fn fills_in_what_a_short_suite_leaves_out() {
        let short = to_value(&parsed("{ id: a, target: { workflow: w }, cases: [{ id: one }] }"));
        assert_eq!(short["variants"][0]["id"], "baseline");
        assert_eq!(short["variants"].as_array().map(Vec::len), Some(1));
        assert_eq!(short["repeats"], 3);
        assert_eq!(short["workspace"], "isolated");
        assert_eq!(
            short["limits"],
            json!({ "maxTrials": 200, "concurrency": 1, "trialTimeoutMs": 1_800_000 })
        );
    }

    #[test]
    fn refuses_what_is_wrong_by_path() {
        for (name, from, to, path, message) in [
            ("an unknown key", "repeats: 5", "repeat: 5", "", "repeat"),
            (
                "an id with a dot",
                "id: clean-change",
                "id: clean.change",
                "cases.1.id",
                "lower-case",
            ),
            (
                "two targets",
                "{ workflow: quick-review }",
                "{ workflow: a, template: b }",
                "target",
                "template",
            ),
            ("no target", "{ workflow: quick-review }", "{}", "target", "a target is"),
            (
                "a field check with two ways",
                "field: verdict,",
                "field: verdict, min: 1,",
                "graders.1",
                "exactly one",
            ),
            (
                "a text check with none",
                ", contains: \"null\"",
                "",
                "cases.0.graders.0",
                "at least one",
            ),
            (
                "an unknown grader",
                "type: outcome",
                "type: vibes",
                "graders.0.type",
                ".",
            ),
            ("too many repeats", "repeats: 5", "repeats: 5000", "repeats", "."),
            (
                "an unknown override",
                "{ templatePack: strict }",
                "{ template: strict }",
                "variants.1.overrides",
                "template",
            ),
        ] {
            assert!(EXAMPLE.contains(from), "{name}");
            let issues = issues_of(&EXAMPLE.replacen(from, to, 1));
            let found = issues.iter().any(|(at, text)| at == path && matches(message, text));
            assert!(found, "{name}: {issues:?}");
        }
    }

    #[test]
    fn refuses_text_that_is_not_yaml_and_a_file_that_is_too_large() {
        assert_eq!(issues_of("cases: [").len(), 1);
        let large = format!("# {}", "x".repeat(4 * 1024 * 1024));
        assert!(issues_of(&large)[0].1.contains("at most"));
    }

    #[test]
    fn says_where_a_file_broke_and_never_quotes_it() {
        for (name, text) in [
            ("suite.yaml", "id: a\ncases:\n  - vars: { token: \"t0p-s3cret }\n"),
            ("suite.yaml", "id: a\nvars: *t0p-s3cret\n"),
            ("suite.yaml", "id: a\nid: b # t0p-s3cret\n"),
            ("suite.json", "{ \"id\": \"a\",\n  \"token\": t0p-s3cret }"),
        ] {
            let error = parse_eval_suite(text, name).expect_err("refused");
            let told = format!("{error} {error:?} {}", json::stringify(&json!(error.details())));
            assert!(!told.contains("t0p") && !told.contains("s3cret"), "{told}");
            let issues = issues_in(&error);
            assert!(issues[0].1.starts_with("the text cannot be read"), "{issues:?}");
        }
    }

    #[test]
    fn gives_the_line_and_column_of_a_fault() {
        let issues = issues_of("id: a\ncases: ]\n");
        assert_eq!(issues[0].1, "the text cannot be read at line 2, column 8");
    }

    #[test]
    fn gives_one_revision_to_one_content_whatever_its_comments_and_key_order() {
        let a = parsed("{ id: a, repeats: 2, target: { workflow: w }, cases: [{ id: one, vars: { x: 1, y: 2 } }] }");
        let b =
            parsed("# hi\ncases: [{ vars: { y: 2, x: 1 }, id: one }]\ntarget: { workflow: w }\nid: a\nrepeats: 2\n");
        assert_eq!(eval_suite_revision(&a), eval_suite_revision(&b));
        let mut c = a.clone();
        c.repeats = 3;
        assert_ne!(eval_suite_revision(&c), eval_suite_revision(&a));
    }
}

mod checking_a_suite {
    use pretty_assertions::assert_eq;

    use super::*;

    type Change = fn(&mut Value);

    #[test]
    fn reports_each_problem_by_path() {
        let cases: [(&str, Change, &str, &str); 24] = [
            (
                "a repeated case",
                |s| s["cases"][1]["id"] = json!("missing-null-check"),
                "cases.1.id",
                "twice",
            ),
            (
                "a repeated variant",
                |s| s["variants"][2]["id"] = json!("strict"),
                "variants.2.id",
                "twice",
            ),
            (
                "a case grader named like the suite's",
                |s| s["cases"][0]["graders"][0]["id"] = json!("verdict"),
                "cases.0.graders.0.id",
                "twice",
            ),
            (
                "more trials than allowed",
                |s| s["limits"]["maxTrials"] = json!(29),
                "limits.maxTrials",
                "plans 30 trials",
            ),
            (
                "a shared workspace run in parallel",
                |s| s["workspace"] = json!("shared"),
                "limits.concurrency",
                "one at a time",
            ),
            (
                "a case nothing decides",
                |s| {
                    for grader in s["graders"].as_array_mut().expect("graders") {
                        grader["required"] = json!(false);
                    }
                },
                "cases.1.graders",
                "required grader",
            ),
            (
                "an unknown workflow",
                |s| s["target"] = json!({ "workflow": "nope" }),
                "target.workflow",
                "\"nope\"",
            ),
            (
                "an unknown version",
                |s| s["target"] = json!({ "workflow": "quick-review", "version": "9" }),
                "target.workflow",
                "version \"9\"",
            ),
            (
                "an unknown variant workflow",
                |s| s["variants"][1]["workflow"] = json!({ "id": "nope" }),
                "variants.1.workflow",
                "\"nope\"",
            ),
            (
                "an unknown pack",
                |s| s["variants"][1]["overrides"] = json!({ "templatePack": "lax" }),
                "variants.1.overrides.templatePack",
                "\"lax\"",
            ),
            (
                "an unknown agent for a role",
                |s| s["variants"][1]["overrides"] = json!({ "roles": { "reviewer": "x" } }),
                "variants.1.overrides.roles.reviewer",
                "\"x\"",
            ),
            (
                "a model for an agent nobody has",
                |s| {
                    s["variants"][1]["overrides"] = json!({ "model": { "claude": "any-model", "x": "any-model" } });
                },
                "variants.1.overrides.model.x",
                "no agent is called \"x\"",
            ),
            (
                "a model with no name",
                |s| s["variants"][1]["overrides"] = json!({ "model": { "claude": "" } }),
                "variants.1.overrides.model.claude",
                "is needed",
            ),
            (
                "an item workflow nobody has",
                |s| s["variants"][1]["overrides"] = json!({ "itemWorkflow": "nope" }),
                "variants.1.overrides.itemWorkflow",
                "no workflow is called \"nope\"",
            ),
            (
                "a missing input",
                |s| s["cases"][0]["vars"] = json!({}),
                "cases.0.vars.diff",
                "required",
            ),
            (
                "an input of the wrong type",
                |s| s["cases"][0]["vars"] = json!({ "diff": 3 }),
                "cases.0.vars.diff",
                ".",
            ),
            (
                "a protected value",
                |s| s["cases"][0]["vars"]["token"] = json!("t0p"),
                "cases.0.vars.token",
                "protected",
            ),
            (
                "an answer to no question",
                |s| s["answers"] = json!({ "review": "approve" }),
                "answers.review",
                "asks a person",
            ),
            (
                "an answer that is not offered",
                |s| s["answers"] = json!({ "ship-gate": "maybe" }),
                "answers.ship-gate",
                "\"maybe\"",
            ),
            (
                "a bad pattern",
                |s| s["cases"][0]["graders"][0]["matches"] = json!("("),
                "cases.0.graders.0.matches",
                "regular",
            ),
            (
                "a bad expression",
                |s| s["graders"][0] = json!({ "id": "e", "type": "expression", "when": "1 +", "required": true }),
                "graders.0.when",
                ".",
            ),
            (
                "a judge nobody can be",
                |s| {
                    s["graders"][0] = json!({
                        "id": "j",
                        "type": "judge",
                        "agent": "x",
                        "rubric": "r",
                        "artifacts": ["review"],
                        "required": true,
                    });
                },
                "graders.0.agent",
                "no agent",
            ),
            // The rest is not in the TypeScript test.
            (
                "a branch for a shared workspace",
                |s| {
                    s["workspace"] = json!("shared");
                    s["cases"][1]["gitRef"] = json!("main");
                },
                "cases.1.gitRef",
                "cannot be moved",
            ),
            (
                "a case's answer to no question",
                |s| s["cases"][1]["answers"] = json!({ "review": "approve" }),
                "cases.1.answers.review",
                "asks a person",
            ),
        ];
        for (name, change, path, message) in cases {
            let result = validate_eval_suite(&suite(change), &context()).expect("checked");
            assert!(!result.ok, "{name}");
            let first = result.errors.iter().find(|issue| issue.path == path);
            let text = first.map(|issue| issue.message.as_str());
            assert!(
                text.is_some_and(|text| matches(message, text)),
                "{name}: {:?}",
                result.errors
            );
        }
    }

    #[test]
    fn never_repeats_a_protected_value_and_allows_the_id_of_a_secret() {
        let given = suite(|s| {
            s["cases"][0]["vars"]["token"] = json!("t0p");
            s["cases"][0]["vars"]["key"] = json!("npm");
        });
        let errors = validate_eval_suite(&given, &context()).expect("checked").errors;
        assert_eq!(paths(&errors), ["cases.0.vars.token"]);
        assert!(!errors[0].message.contains("t0p"));
    }

    #[test]
    fn names_a_missing_target_once_not_once_a_variant() {
        let given = suite(|s| s["target"] = json!({ "workflow": "nope" }));
        assert_eq!(
            validate_eval_suite(&given, &context()).expect("checked").errors.len(),
            1
        );
    }

    fn asking(id: &str, outer: &str, inner: Option<&str>) -> Arc<WorkflowDefinition> {
        let gate = |options: &str| format!("{{ type: gate, question: \"?\", options: [{options}] }}");
        let more = inner.map_or_else(
            || "{ type: set, vars: {} }".to_owned(),
            |inner| {
                format!(
                    "{{ type: loop, mode: until, condition: \"true\", body: {{ graph: {{ start: s, nodes: {{ s: {{ type: \
                     start }}, ship: {}, e: {{ type: end }} }}, edges: [{{ from: s, to: ship }}, {{ from: ship, to: e \
                     }}] }} }} }}",
                    gate(inner)
                )
            },
        );
        let text = format!(
            "\nid: {id}\nname: {id}\nstart: start\nnodes:\n  start: {{ type: start }}\n  ship: {}\n  more: {more}\n  \
             done: {{ type: end }}\nedges: [{{ from: start, to: ship }}, {{ from: ship, to: more }}, {{ from: more, \
             to: done }}]\n",
            gate(outer)
        );
        Arc::new(parse_workflow(&text, "test").expect("a workflow"))
    }

    /// What is wrong with `answer` to `ship`, given for the suite or for its one case.
    fn check(
        answer: &str,
        a: &Arc<WorkflowDefinition>,
        b: &Arc<WorkflowDefinition>,
        per_case: bool,
    ) -> Vec<ValidationIssue> {
        let given = format!("ship: \"{answer}\"");
        let (case, whole) = if per_case {
            (given.as_str(), "")
        } else {
            ("", given.as_str())
        };
        let s = parsed(&format!(
            "\nid: s\ntarget: {{ workflow: a }}\ncases: [{{ id: one, answers: {{ {case} }} }}]\nvariants: [{{ id: old \
             }}, {{ id: new, workflow: {{ id: b }} }}]\ngraders: [{{ id: done, type: outcome }}]\nanswers: {{ {whole} \
             }}\n"
        ));
        let context = EvalValidationContext {
            workflow: Some(Rc::new(|id, _| Some(if id == "a" { a.clone() } else { b.clone() }))),
            ..EvalValidationContext::default()
        };
        validate_eval_suite(&s, &context).expect("checked").errors
    }

    #[test]
    fn an_answer_must_be_an_option_of_the_question_in_every_variant() {
        let (a, b) = (asking("a", "go, stop", None), asking("b", "go, wait", None));
        assert_eq!(check("go", &a, &b, false), []);
        assert_eq!(
            check("stop", &a, &b, false),
            [ValidationIssue::new(
                "answers.ship",
                "\"stop\" is an option of only some of the 2 questions called \"ship\""
            )]
        );
        assert_eq!(paths(&check("wait", &a, &b, true)), ["cases.0.answers.ship"]);
    }

    #[test]
    fn an_answer_must_be_an_option_of_a_nested_question_with_the_same_id() {
        let nested = asking("a", "go, stop", Some("go, wait"));
        assert_eq!(check("go", &nested, &nested, false), []);
        assert_eq!(check("stop", &nested, &nested, false).len(), 1);
        assert_eq!(check("wait", &nested, &nested, false).len(), 1);
    }

    #[test]
    fn warns_about_twins_an_unanswered_gate_and_an_artifact_no_step_makes() {
        let given = suite(|s| {
            s["variants"][1].as_object_mut().expect("a variant").remove("overrides");
            s["answers"] = json!({});
            s["graders"][1]["artifact"] = json!("reveiw");
        });
        let result = validate_eval_suite(&given, &context()).expect("checked");
        assert!(result.ok);
        assert_eq!(
            paths(&result.warnings),
            ["variants.1", "graders.1", "cases.0.answers", "cases.1.answers"]
        );
    }

    #[test]
    fn checks_a_prompt_targets_template_and_agent_and_refuses_a_workflow_variant_of_it() {
        let given = suite(|s| {
            s["target"] = json!({ "template": "nope", "agent": { "role": "nobody" } });
            s["variants"][1] = json!({ "id": "strict", "workflow": { "id": "quick-review" } });
        });
        let errors = validate_eval_suite(&given, &context()).expect("checked").errors;
        assert_eq!(
            paths(&errors),
            ["target.template", "target.agent", "variants.1.workflow"]
        );
    }

    #[test]
    fn checks_what_it_can_with_no_workspace_at_hand() {
        let given = suite(|s| s["target"] = json!({ "workflow": "anything" }));
        let result = validate_eval_suite(&given, &EvalValidationContext::default()).expect("checked");
        assert!(result.ok);
    }
}

mod planning_trials {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn plans_each_case_variant_and_repeat_once_the_same_way_every_time() {
        let plan = plan_eval_trials(&parsed(EXAMPLE));
        assert_eq!(plan.len(), 2 * 3 * 5);
        let ids: HashSet<&str> = plan.iter().map(|trial| trial.trial_id.as_str()).collect();
        assert_eq!(ids.len(), plan.len());
        assert_eq!(plan_eval_trials(&parsed(EXAMPLE)), plan);
        assert_eq!(
            to_value(&plan[0]),
            json!({
                "trialId": "missing-null-check.baseline.1",
                "caseId": "missing-null-check",
                "variantId": "baseline",
                "repeat": 1,
            })
        );
    }

    #[test]
    fn finishes_a_repeat_of_everything_before_the_next_and_rotates_who_goes_first() {
        let plan = plan_eval_trials(&parsed(EXAMPLE));
        assert!(plan.is_sorted_by_key(|trial| trial.repeat));
        let first: HashSet<&str> = plan
            .iter()
            .step_by(3)
            .map(|trial: &EvalTrialPlan| &*trial.variant_id)
            .collect();
        assert_eq!(first, HashSet::from(["baseline", "strict", "haiku"]));
    }
}

mod what_a_trial_counts_as {
    use pretty_assertions::assert_eq;

    use super::*;

    fn graders() -> Vec<EvalGrader> {
        let grader = |id: &str, kind: &str, required: bool| json!({ "id": id, "type": kind, "artifact": "a", "field": "f", "exists": true, "ignoreCase": false, "required": required });
        [
            grader("a", "field", true),
            grader("b", "text", true),
            grader("note", "text", false),
        ]
        .map(made)
        .into()
    }

    fn made(grader: Value) -> EvalGrader {
        json::from_value(grader).expect("a grader")
    }

    fn outcome(required: bool) -> EvalGrader {
        made(json!({ "id": "o", "type": "outcome", "expect": "success", "required": required }))
    }

    fn grade(id: &str, verdict: &str) -> EvalGrade {
        json::from_value(json!({ "graderId": id, "verdict": verdict, "reason": "" })).expect("a grade")
    }

    fn grades(of: &[(&str, &str)]) -> Vec<EvalGrade> {
        of.iter().map(|(id, verdict)| grade(id, verdict)).collect()
    }

    fn passing() -> Vec<EvalGrade> {
        grades(&[("a", "pass"), ("b", "pass"), ("note", "pass")])
    }

    fn trial(status: Option<EvalTrialStatus>, outcome: Option<EvalTrialOutcome>) -> EvalTrialState {
        let mut trial = EvalTrialState::new(plan_eval_trials(&parsed(EXAMPLE)).remove(0));
        trial.status = status;
        trial.outcome = outcome;
        trial
    }

    fn finished(outcome: EvalTrialOutcome) -> EvalTrialState {
        trial(Some(EvalTrialStatus::Finished), Some(outcome))
    }

    #[test]
    fn a_finished_trial_goes_by_its_required_graders() {
        let success = finished(EvalTrialOutcome::Success);
        for (name, given, verdict) in [
            (
                "passes when every required grader passed",
                grades(&[("a", "pass"), ("b", "pass"), ("note", "fail")]),
                EvalTrialVerdict::Pass,
            ),
            (
                "fails when one failed, whatever another could not tell",
                grades(&[("a", "ungraded"), ("b", "fail"), ("note", "pass")]),
                EvalTrialVerdict::Fail,
            ),
            (
                "is ungraded when one could not tell",
                grades(&[("a", "pass"), ("b", "ungraded"), ("note", "pass")]),
                EvalTrialVerdict::Ungraded,
            ),
            (
                "is ungraded when a grade is missing",
                grades(&[("a", "pass"), ("note", "pass")]),
                EvalTrialVerdict::Ungraded,
            ),
        ] {
            assert_eq!(
                eval_trial_verdict(&success, &graders(), &given),
                Some(verdict),
                "{name}"
            );
        }
    }

    #[test]
    fn does_not_pass_a_trial_nothing_was_asked_to_decide() {
        let success = finished(EvalTrialOutcome::Success);
        let verdict = eval_trial_verdict(&success, &graders()[2..], &grades(&[("note", "pass")]));
        assert_eq!(verdict, Some(EvalTrialVerdict::Ungraded));
    }

    #[test]
    fn fails_a_run_that_ended_badly_though_every_grader_passed() {
        for outcome_of_run in [EvalTrialOutcome::Failure, EvalTrialOutcome::Cancelled] {
            let ended = finished(outcome_of_run);
            assert_eq!(
                eval_trial_verdict(&ended, &graders(), &passing()),
                Some(EvalTrialVerdict::Fail)
            );
            // A grader that only takes a note does not say what was expected.
            let mut noted = graders();
            noted.push(outcome(false));
            assert_eq!(
                eval_trial_verdict(&ended, &noted, &passing()),
                Some(EvalTrialVerdict::Fail)
            );
        }
    }

    #[test]
    fn fails_a_finished_trial_that_does_not_say_how_it_ended() {
        let ended = trial(Some(EvalTrialStatus::Finished), None);
        assert_eq!(
            eval_trial_verdict(&ended, &graders(), &passing()),
            Some(EvalTrialVerdict::Fail)
        );
    }

    #[test]
    fn lets_a_required_outcome_grader_expect_a_failure() {
        let mut expecting = graders();
        expecting.push(outcome(true));
        let ended = finished(EvalTrialOutcome::Failure);
        let with = |verdict: &str| [passing(), grades(&[("o", verdict)])].concat();
        let verdict = |given: &[EvalGrade]| eval_trial_verdict(&ended, &expecting, given);
        assert_eq!(verdict(&with("pass")), Some(EvalTrialVerdict::Pass));
        assert_eq!(verdict(&with("fail")), Some(EvalTrialVerdict::Fail));
        assert_eq!(verdict(&passing()), Some(EvalTrialVerdict::Ungraded));
    }

    #[test]
    fn never_reads_another_status_as_a_pass_even_with_passing_grades() {
        let verdict = |status| eval_trial_verdict(&trial(status, None), &graders(), &passing());
        assert_eq!(verdict(None), None);
        assert_eq!(verdict(Some(EvalTrialStatus::TimedOut)), Some(EvalTrialVerdict::Fail));
        assert_eq!(
            verdict(Some(EvalTrialStatus::NeedsPerson)),
            Some(EvalTrialVerdict::NeedsPerson)
        );
        for status in [
            EvalTrialStatus::NotRun,
            EvalTrialStatus::Cancelled,
            EvalTrialStatus::Unknown,
        ] {
            assert_eq!(verdict(Some(status)), Some(EvalTrialVerdict::NotRun));
        }
    }
}

mod the_files_in_evals {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn reads_the_good_ones_and_says_what_is_wrong_with_the_rest() {
        let dir = TempTree::new();
        dir.write("evals/review-finds-bugs.yaml", EXAMPLE);
        dir.write("evals/broken.yaml", "cases: [");
        dir.write("evals/other-name.yaml", EXAMPLE);
        dir.write("evals/notes.md", "not a suite");
        let found = load_eval_suites(dir.as_str()).expect("read");
        let told = found.iter().map(|file| match &file.suite {
            Ok(suite) => suite.id.clone(),
            Err(error) => error.code().to_string(),
        });
        let told: Vec<String> = told.collect();
        assert_eq!(told, ["EVAL_INVALID", "EVAL_INVALID", "review-finds-bugs"]);
    }

    #[test]
    fn refuses_both_of_two_files_with_one_id() {
        let dir = TempTree::new();
        dir.write("evals/review-finds-bugs.yaml", EXAMPLE);
        dir.write("evals/review-finds-bugs.yml", EXAMPLE);
        let found = load_eval_suites(dir.as_str()).expect("read");
        assert_eq!(found.len(), 2);
        assert!(found.iter().all(|file| file.suite.is_err()));
    }

    #[test]
    fn finds_none_where_there_is_no_directory() {
        assert!(load_eval_suites(TempTree::new().as_str()).expect("read").is_empty());
    }
}

mod the_journals_events {
    use pretty_assertions::assert_eq;

    use super::*;

    fn event(more: Value) -> Value {
        let mut whole = json!({
            "v": 1,
            "experimentId": new_id(IdPrefix::Experiment),
            "seq": 2,
            "at": "2026-12-25T00:00:00.000Z",
            "trialId": "a.b.1",
            "attempt": 1,
        });
        let fields = whole.as_object_mut().expect("an object");
        fields.extend(more.as_object().expect("an object").clone());
        whole
    }

    fn accepted(event: &Value) -> bool {
        EVAL_EVENT_SCHEMA.parse(event).is_ok()
    }

    #[test]
    fn takes_an_id_as_new_id_mints_it() {
        let id = new_id(IdPrefix::Experiment);
        assert!(EXPERIMENT_ID_SCHEMA.parse(&json!(id)).is_ok());
        assert!(EXPERIMENT_ID_SCHEMA.parse(&json!(id.to_lowercase())).is_err());
    }

    #[test]
    fn round_trips_a_created_experiment_through_json_unchanged() {
        let s = parsed(EXAMPLE);
        let revision = format!("sha256:{}", "0".repeat(64));
        let mut created = event(json!({
            "seq": 0,
            "type": "experiment.created",
            "suite": to_value(&s),
            "pins": {
                "suiteRevision": eval_suite_revision(&s),
                "workflows": { "baseline": { "id": "quick-review", "version": "1", "revision": revision } },
            },
            "trials": to_value(&plan_eval_trials(&s)),
        }));
        let fields = created.as_object_mut().expect("an object");
        fields.shift_remove("trialId");
        fields.shift_remove("attempt");
        let read: EvalEvent = json::from_value(EVAL_EVENT_SCHEMA.parse(&created).expect("an event")).expect("an event");
        assert_eq!(to_value(&read), created);
    }

    #[test]
    fn says_how_a_finished_trials_run_ended_and_only_a_finished_ones() {
        let ok = |mut more: Value| {
            more["type"] = json!("trial.finished");
            accepted(&event(more))
        };
        assert!(ok(json!({ "status": "finished", "outcome": "failure" })));
        assert!(!ok(json!({ "status": "finished" })));
        assert!(ok(json!({ "status": "timed-out" })));
        assert!(!ok(json!({ "status": "timed-out", "outcome": "success" })));
    }

    #[test]
    fn refuses_a_grade_whose_reason_is_more_than_a_line_and_a_third_attempt() {
        let graded = |attempt: i64, reason: &str| {
            let grade = json!({ "graderId": "a", "verdict": "pass", "reason": reason });
            event(json!({ "type": "trial.graded", "attempt": attempt, "round": 1, "grades": [grade] }))
        };
        assert!(accepted(&graded(1, "because")));
        assert!(!accepted(&graded(1, "a\nb")));
        assert!(!accepted(&graded(3, "because")));
    }
}
