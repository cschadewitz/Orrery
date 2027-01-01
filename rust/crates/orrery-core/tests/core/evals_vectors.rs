//! Evals against what the TypeScript answers (rust/vectors/core/evals.rec.mjs).

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use orrery_base::Result;
use orrery_core::evals::{
    CasePair, EVAL_PATTERNS_ARGUMENT, EvalArtifact, EvalCaseSuite, EvalCheckOptions, EvalJudgeArtifact,
    EvalJudgeMaterial, EvalPatternProgram, EvalValidationContext, ExperimentFold, GradableTrial,
    chance_of_no_difference, describe_eval_comparison, eval_case_from_run, eval_case_vars, eval_given_kind,
    eval_judge_question, eval_prompt_workflow, eval_report, eval_suite_revision, experiment_refusal,
    grade_with_built_in_checks, parse_eval_suite, pass_rate_difference, pass_rate_difference_interval,
    pass_rate_interval, plan_eval_trials, read_eval_judge_answer, validate_eval_suite,
};
use orrery_core::template::TemplateRegistry;
use orrery_core::util::hash::sha256;
use orrery_core::workflow::parse_workflow;
use orrery_js::json::{self, to_value};
use orrery_model::evals::ExperimentState;
use orrery_model::{
    AgentSelector, EVAL_EVENT_SCHEMA, EVAL_GRADER_SCHEMA, EvalCase, EvalEvent, EvalGrader, EvalSuite, EvalTarget,
    EvalTrialOutcome, EvalUsage, OrreryEvent, RunState, WorkflowDefinition,
};
use orrery_schema::Parse;
use orrery_testkit::local;
use orrery_vectors::{Answer, Case};
use serde_json::{Value, json};

use crate::edits::{Documents, From};
use crate::expr_vectors::refusal;
use crate::support::repo_file;

const FROM_RUN: &str = "run_01JABCDEFGHJKMNPQRST5M579G";

fn answered(result: Result<Value>) -> Answer {
    match result {
        Ok(value) => Answer::Output(json::stringify(&value)),
        Err(error) => refusal(&error),
    }
}

/// The suite with every field, after a case's edits.
fn edited(files: &mut Documents, input: &Value) -> Result<EvalSuite> {
    let every = From {
        file: Some("rust/vectors/core/evals-every.yaml".to_owned()),
        edits: json::from_value(input["edits"].clone()).expect("edits"),
    };
    parse_eval_suite(&json::stringify(&files.document(&every)), "every.json")
}

#[test]
fn reads_a_suite_as_typescript_does() {
    let mut files = Documents::default();
    orrery_vectors::load("core/evals.suite").check(|case| {
        let input: Value = case.input();
        answered(edited(&mut files, &input).map(|suite| {
            let plan = plan_eval_trials(&suite);
            let ids: Vec<&str> = plan.iter().map(|trial| trial.trial_id.as_str()).collect();
            let written = to_value(&suite);
            json!({
                "revision": eval_suite_revision(&suite),
                "written": if input["whole"] == true {
                    written
                } else {
                    json!(sha256(&json::stringify(&written)))
                },
                "trials": if suite.repeats > 9 { json!(ids.len()) } else { json!(ids.join(" ")) },
            })
        }))
    });
}

#[test]
fn reads_a_suites_text_as_typescript_does() {
    orrery_vectors::load("core/evals.text").check(|case| {
        let input: Value = case.input();
        let text = |name: &str| input[name].as_str().expect("text");
        answered(parse_eval_suite(text("text"), text("name")).map(|suite| json!(eval_suite_revision(&suite))))
    });
}

fn workspace() -> EvalValidationContext<'static> {
    let files = [
        "rust/vectors/core/workflow-every.yaml",
        "workflows/ai-sdlc.yaml",
        "workflows/program.yaml",
    ];
    let workflows: HashMap<String, Arc<WorkflowDefinition>> = files
        .into_iter()
        .map(|file| {
            let definition = parse_workflow(&repo_file(file), file).expect(file);
            (definition.id.clone(), Arc::new(definition))
        })
        .collect();
    EvalValidationContext {
        workflow: Some(Rc::new(move |id, version| {
            let found = workflows.get(id)?;
            version
                .is_none_or(|version| found.version == version)
                .then(|| found.clone())
        })),
        has_template: Some(Rc::new(|id| id == "review")),
        has_template_pack: Some(Rc::new(|pack| pack == "strict")),
        has_agent: Some(Rc::new(|agent| {
            let name = match agent {
                AgentSelector::String(name) => name,
                AgentSelector::Id(agent) => &agent.id,
                AgentSelector::Role(agent) => &agent.role,
            };
            name == "claude" || name == "planner"
        })),
        templates: None,
    }
}

#[test]
fn finds_in_a_suite_what_typescript_finds() {
    let mut files = Documents::default();
    let workspace = workspace();
    let nothing = EvalValidationContext::default();
    orrery_vectors::load("core/evals.check").check(|case| {
        let input: Value = case.input();
        let context = if input["alone"] == true { &nothing } else { &workspace };
        let checked = edited(&mut files, &input).and_then(|suite| validate_eval_suite(&suite, context));
        answered(checked.map(|result| to_value(&result)))
    });
}

fn prompt(input: &Value) -> Result<Value> {
    let suite = parse_eval_suite(&json::stringify(&input["suite"]), "<inline>")?;
    let mut templates = TemplateRegistry::default();
    for source in input["templates"].as_array().expect("templates") {
        templates.register_source(source.as_str().expect("text"), None)?;
    }
    let EvalTarget::Template(target) = &suite.target else {
        panic!("not a prompt")
    };
    let id = eval_prompt_workflow(target, &suite, &templates)?.id;
    let context = EvalValidationContext {
        templates: Some(&templates),
        ..EvalValidationContext::default()
    };
    let vars: Vec<_> = suite.cases.iter().map(eval_case_vars).collect();
    let mut answer = json!({ "workflow": id, "vars": vars });
    let found = to_value(&validate_eval_suite(&suite, &context)?);
    let fields = answer.as_object_mut().expect("an object");
    fields.extend(found.as_object().expect("an object").clone());
    Ok(answer)
}

#[test]
fn finds_in_a_prompts_suite_what_typescript_finds() {
    orrery_vectors::load("core/evals.prompt").check(|case| answered(prompt(&case.input())));
}

#[test]
fn a_given_artifact_is_of_the_kind_its_name_says_in_typescript() {
    orrery_vectors::load("core/evals.given").check(|case| {
        let name: String = case.input();
        Answer::Output(json::stringify(&json!(eval_given_kind(&name))))
    });
}

const ID: &str = "exp_01ARZ3NDEKTSV4RRFFQ69G5FAV";
const AT: &str = "2026-12-25T00:00:00.000Z";

#[test]
fn folds_a_journal_as_typescript_does() {
    // By value: a state's keys come in the order of its type here, and as they were added there.
    orrery_vectors::load("core/evals.fold").check_values(|case| {
        let inputs: Vec<Value> = case.input();
        let mut fold = ExperimentFold::new(ID);
        let told: Vec<String> = inputs
            .into_iter()
            .map(|mut event| {
                let fields = event.as_object_mut().expect("an event");
                fields.entry("seq").or_insert_with(|| json!(fold.next_seq()));
                fields.insert("v".to_owned(), json!(1));
                fields.insert("experimentId".to_owned(), json!(ID));
                fields.insert("at".to_owned(), json!(AT));
                let event = EVAL_EVENT_SCHEMA.parse(&event).expect("an event");
                let event: EvalEvent = json::from_value(event).expect("an event");
                match fold.apply(&event) {
                    Ok(()) => "applied".to_owned(),
                    Err(error) => {
                        let why = experiment_refusal(&error).expect("a refusal");
                        format!("{}: {}", why.as_str(), error.message())
                    }
                }
            })
            .collect();
        let mut answer = json!({ "told": told });
        if let Some(state) = fold.state() {
            let mut state = to_value(state);
            state.as_object_mut().expect("a state").shift_remove("suite");
            answer["state"] = state;
        }
        Answer::json(&answer)
    });
}

/// Where the two differ by more than the last digits of a number: a cosine's are each system's own.
fn differs(path: &str, a: &Value, b: &Value) -> Option<String> {
    let near = |a: f64, b: f64| (a - b).abs() <= 1e-9 * f64::max(1.0, b.abs());
    let same = match (a, b) {
        (Value::Number(a), Value::Number(b)) => near(a.as_f64()?, b.as_f64()?),
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            let mut items = a.iter().zip(b).enumerate();
            return items.find_map(|(i, (a, b))| differs(&format!("{path}.{i}"), a, b));
        }
        (Value::Object(a), Value::Object(b)) if a.keys().eq(b.keys()) => {
            let mut fields = a.iter().zip(b.values());
            return fields.find_map(|((key, a), b)| differs(&format!("{path}.{key}"), a, b));
        }
        _ => a == b,
    };
    (!same).then(|| format!("{path}: {a} here, {b} there"))
}

fn check_closely(name: &str, run: impl Fn(&Case) -> Result<Value>) {
    for case in orrery_vectors::load(name).cases() {
        match (&case.answer, run(case)) {
            (Answer::Output(there), Ok(here)) => {
                let there: Value = json::parse(there).expect("JSON");
                let difference = differs("", &here, &there);
                assert!(difference.is_none(), "{name} {}: {difference:?}", case.name);
            }
            (there, here) => assert_eq!(answered(here), *there, "{name} {}", case.name),
        }
    }
}

#[test]
fn reckons_as_typescript_does() {
    check_closely("core/evals.statistics", |case| {
        let input: Value = case.input();
        let cases: Vec<CasePair> = json::from_value(input["cases"].clone()).expect("cases");
        let comparisons = input["comparisons"].as_u64().expect("a number") as usize;
        let rates: Vec<_> = cases.iter().map(|c| pass_rate_interval(c.passes, c.trials)).collect();
        Ok(json!({
            "rates": to_value(&rates),
            "difference": pass_rate_difference(&cases),
            "interval": to_value(&pass_rate_difference_interval(&cases, comparisons)?),
            "chance": chance_of_no_difference(&cases),
        }))
    });
}

#[test]
fn reports_what_typescript_reports() {
    check_closely("core/evals.report", |case| {
        let state: ExperimentState = json::from_value(case.input()).expect("a state");
        let report = eval_report(&state)?;
        let words: Vec<String> = report.comparisons.iter().map(describe_eval_comparison).collect();
        Ok(json!({ "report": to_value(&report), "words": words }))
    });
}

struct Trial {
    case: EvalCase,
    state: RunState,
    artifacts: Vec<EvalArtifact>,
}

fn trial() -> Trial {
    let whole: Value = orrery_vectors::load("core/evals.trial").cases()[0].answer.output();
    let artifacts = whole["artifacts"]
        .as_array()
        .expect("artifacts")
        .iter()
        .map(|artifact| {
            let mut fields = artifact.as_object().expect("an artifact").clone();
            let content = fields.shift_remove("content");
            EvalArtifact {
                artifact: json::from_value(Value::Object(fields)).expect("an artifact"),
                content: content.and_then(|content| content.as_str().map(str::to_owned)),
            }
        });
    Trial {
        artifacts: artifacts.collect(),
        case: json::from_value(whole["case"].clone()).expect("a case"),
        state: json::from_value(whole["state"].clone()).expect("a state"),
    }
}

#[test]
fn grades_as_typescript_does() {
    let trial = trial();
    let program = EvalPatternProgram {
        file: env!("CARGO_BIN_EXE_orrery-eval-patterns").into(),
        args: vec![EVAL_PATTERNS_ARGUMENT.into()],
    };
    orrery_vectors::load("core/evals.grade").check(|case| {
        let input: Value = case.input();
        let graders = input["graders"].as_array().expect("graders").iter().enumerate();
        let graders: Vec<EvalGrader> = graders
            .map(|(i, grader)| {
                let mut whole = json!({ "id": format!("g{i}") });
                let fields = whole.as_object_mut().expect("an object");
                fields.extend(grader.as_object().expect("a grader").clone());
                json::from_value(EVAL_GRADER_SCHEMA.parse(&whole).expect("a grader")).expect("a grader")
            })
            .collect();
        let of = &input["trial"];
        let outcome = of["outcome"].as_str().and_then(EvalTrialOutcome::parse);
        let usage: Option<EvalUsage> = of
            .get("usage")
            .map(|usage| json::from_value(usage.clone()).expect("a usage"));
        let given = GradableTrial {
            case: &trial.case,
            state: &trial.state,
            outcome,
            artifacts: &trial.artifacts,
            duration_ms: of["durationMs"].as_i64(),
            usage: usage.as_ref(),
            redact: &|text| text.replace("hunter2", "[redacted]"),
        };
        let options = EvalCheckOptions::new(Some(program.clone()));
        let grades = local(async { grade_with_built_in_checks(&graders, &given, &options).await });
        Answer::Output(json::stringify(&to_value(&grades)))
    });
}

#[test]
fn asks_a_judge_what_typescript_asks() {
    const JUDGED: &str = "2026-12-24T00:00:00.000Z";
    let artifact = |name: &str, kind: &str, version, at: &str, text: Option<&str>| EvalJudgeArtifact {
        name: name.to_owned(),
        kind: kind.to_owned(),
        version,
        created_at: at.to_owned(),
        text: text.map(str::to_owned),
    };
    let judged = [
        artifact("review", "doc", 1, AT, Some("old hunter2")),
        artifact("review", "doc", 2, AT, Some("new \"quoted\"\u{2028}\u{7} é 😀")),
        artifact("plan", "plan", 1, JUDGED, Some("first plan")),
        artifact("other", "plan", 1, AT, Some("later plan")),
        artifact("picture", "image", 1, AT, None),
    ];
    orrery_vectors::load("core/evals.question").check(|case| {
        let input: Value = case.input();
        let big = [artifact(
            "big",
            "doc",
            1,
            AT,
            Some(&"x".repeat(input["size"].as_u64().unwrap_or_default() as usize)),
        )];
        let mut grader = json!({ "id": "j", "type": "judge", "agent": "claude", "required": true });
        let fields = grader.as_object_mut().expect("an object");
        fields.extend(input["grader"].as_object().expect("a grader").clone());
        let mut of = json!({ "graders": [], "answers": {} });
        let fields = of.as_object_mut().expect("an object");
        fields.extend(input["material"]["case"].as_object().expect("a case").clone());
        let secrets: Option<Vec<String>> = input["material"]
            .get("secrets")
            .map(|secrets| json::from_value(secrets.clone()).expect("secrets"));
        let material = EvalJudgeMaterial {
            case: &json::from_value(of).expect("a case"),
            artifacts: if input.get("size").is_some() { &big } else { &judged },
            secrets: &secrets.unwrap_or_default(),
        };
        let answer = match eval_judge_question(&json::from_value(grader).expect("a judge"), &material) {
            Ok(asked) => json!({ "system": asked.system, "schema": asked.schema, "text": asked.text }),
            Err(decision) => json!({ "grade": decided(&decision) }),
        };
        Answer::Output(json::stringify(&answer))
    });
}

fn decided(decision: &orrery_core::evals::EvalJudgeDecision) -> Value {
    let mut answer = json!({ "verdict": decision.verdict.as_str() });
    if let Some(score) = decision.score {
        answer["score"] = json::number(score);
    }
    answer["reason"] = json!(decision.reason);
    answer
}

#[test]
fn reads_a_judges_answer_as_typescript_does() {
    orrery_vectors::load("core/evals.answer").check(|case| {
        let input: Value = case.input();
        let secrets: Vec<String> = json::from_value(input["secrets"].clone()).expect("secrets");
        let answer = input["answer"].as_str().expect("text");
        let decision = read_eval_judge_answer(input["passAt"].as_f64(), answer, &secrets);
        Answer::Output(json::stringify(&decided(&decision)))
    });
}

fn each<T: Parse>(list: &Value) -> Vec<T> {
    let list = list.as_array().expect("a list").iter();
    list.map(|item| T::parse(item).expect("one of them")).collect()
}

#[test]
fn makes_a_case_from_a_run_as_typescript_does() {
    orrery_vectors::load("core/evals.from-run").check(|case| {
        let input: Value = case.input();
        let definition = parse_workflow(&json::stringify(&input["definition"]), "").expect("a definition");
        let parts = input["parts"].as_array().expect("parts").iter().enumerate();
        let events = parts.map(|(seq, part)| {
            let mut event = json!({ "id": format!("evt_{seq}"), "runId": FROM_RUN, "seq": seq, "at": AT });
            let fields = event.as_object_mut().expect("an object");
            fields.extend(part.as_object().expect("a part").clone());
            OrreryEvent::parse(&event).expect("an event")
        });
        let events: Vec<OrreryEvent> = events.collect();
        let suite = input.get("suite").map(|suite| EvalCaseSuite {
            cases: each(&suite["cases"]),
            graders: each(&suite["graders"]),
            workspace: json::from_value(suite["workspace"].clone()).expect("a workspace"),
        });
        let made = eval_case_from_run(&events, &definition, suite.as_ref());
        answered(made.map(|made| {
            let missing = made.missing.iter();
            let missing = missing.map(|input| json!({ "name": input.name, "message": input.message }));
            json!({ "case": to_value(&made.case), "missing": missing.collect::<Value>(), "notes": made.notes })
        }))
    });
}
