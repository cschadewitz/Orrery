//! packages/integrations/test/jev-eval.test.ts, "custom:jev-eval": the node in runs, against a
//! scripted provider: the three primitives, the artifact and its provenance, every way a response can
//! be wrong, provider failures, the bounded state, and the downstream routing that reads the answers.
//! No network anywhere, but for the opt-in `live`.
//!
//! The same file's `JevHttpProvider` and `validateJevResponse` are beside the modules they test.

mod live;
mod support;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use orrery_base::{Json, json};
use orrery_core::workflow::{ValidationContext, parse_workflow, validate_workflow};
use orrery_fetch::{Request, Response};
use orrery_js::json::{stringify, to_value};
use orrery_js::regexp;
use orrery_model::recovery::needs_effect_review;
use orrery_model::workflow::ValidationResult;
use orrery_model::{RunState, StepRun};
use orrery_run::orchestrator::Orchestrator as _;
use orrery_run::step::NodeExecutorRegistry;
use orrery_testkit::{assert_includes, local};
use orrery_triggers::jev::{JevEvalOptions, JevHttpProvider, JevProviderError, register_jev_eval};
use pretty_assertions::assert_eq;

use support::*;

const ACCEPTANCE: &str = "1. An export button on the settings page. 2. It works in Safari.";
const PINNED: &str = "model: jev-1.13.0";
const RUBRIC: &str = "    rubric: { id: test/shadow, version: 2 }\n";

/// One run of `yaml`, with what `provider` answers.
async fn judged(yaml: &str, provider: &Rc<ScriptedJevProvider>) -> RunState {
    let h = JevTestHarness::new(yaml, asking(provider));
    h.run("routed", ACCEPTANCE).await
}

/// One run of the workflow, with `body` as the provider's answer.
async fn answered(body: Json) -> RunState {
    judged(&routed(), &ScriptedJevProvider::answering(body)).await
}

#[track_caller]
fn completed(state: &RunState) {
    assert_eq!(state.run.status.as_str(), "completed", "{:?}", state.run.error);
}

/// The run failed, with an error that has what `error` names.
#[track_caller]
fn failed(state: &RunState, error: Json) {
    assert_includes(&state.run, json!({ "status": "failed", "error": error }));
}

#[track_caller]
fn failed_saying(state: &RunState, part: &str) {
    assert_eq!(state.run.status.as_str(), "failed");
    let message = &state.run.error.as_ref().unwrap().message;
    assert!(message.contains(part), "{message}");
}

fn choice(state: &RunState, node_id: &str) -> Option<String> {
    step_for(state, node_id).result.as_ref()?.choice.clone()
}

/// The answer was not nothing, so the step waits for review (#357).
#[track_caller]
fn waits_for_review(step: &StepRun) {
    assert_eq!(to_value(step).get("noEffect"), None);
    assert!(needs_effect_review(step));
}

fn throws(message: &str, retryable: bool, status: u16) -> Scripted {
    Scripted::Throws(JevProviderError::new(message, retryable, Some(status)))
}

/// A provider that fails the first time and would answer the second.
fn failing_once(message: &str, retryable: bool, status: u16) -> Rc<ScriptedJevProvider> {
    ScriptedJevProvider::new([throws(message, retryable, status), Scripted::Body(good_answers())])
}

#[test]
fn evaluates_the_three_primitives_records_a_provenance_carrying_artifact_and_routes_on_the_answers() {
    local(async {
        let provider = ScriptedJevProvider::answering(good_answers());
        let h = JevTestHarness::new(&routed(), asking(&provider));
        let state = h.run("routed", ACCEPTANCE).await;
        completed(&state);
        assert_includes(&state.run, json!({ "outcome": "success" }));
        assert_eq!(ended_at(&state), Some("agree"));

        // The request: only the named inputs, keyed by alias, plus the rendered context; the pinned
        // model; the questions verbatim.
        assert_eq!(provider.asked(), 1);
        let request = provider.requests.borrow()[0].clone();
        assert_eq!(request.model, "jev-1.13.0");
        let mut asked: Vec<_> = request.questions.keys().map(String::as_str).collect();
        asked.sort_unstable();
        assert_eq!(asked, ["conflict", "coverage", "tested"]);
        assert_eq!(
            request.state,
            json!({
                "artifacts": {
                    "implementation": "---\nstatus: done\n---\nAdded the export button.",
                    "report": "---\npassed: true\n---\nexport.test.ts covers it.",
                },
                "context": { "acceptance": ACCEPTANCE },
            })
        );

        // The artifact: kind evaluation, parents = the judged inputs, front matter carrying the whole
        // record.
        let [artifact] = artifacts_of_kind(&state, "evaluation")[..] else {
            panic!("one evaluation")
        };
        let implementation = artifacts_of_kind(&state, "implementation")[0];
        let report = artifacts_of_kind(&state, "test-report")[0];
        assert_eq!(artifact.name, "jev");
        let mut parents = artifact.parents.clone();
        parents.sort();
        let mut inputs = vec![implementation.id.clone(), report.id.clone()];
        inputs.sort();
        assert_eq!(parents, inputs);
        assert_includes(&artifact.produced_by, json!({ "runId": state.run.id, "nodeId": "jev" }));

        let document = h.front_matter(artifact).await;
        let data = &document.data;
        assert_includes(
            data,
            json!({
                "status": "ok",
                "rubric": { "id": "test/shadow", "version": 2 },
                "model": { "requested": "jev-1.13.0", "resolved": "jev-1.13.0" },
                "usage": { "inputTokens": 512, "outputTokens": 12 },
                "missingInputs": ["review"],
                "maxStateChars": 96_000,
                "answers": {
                    "conflict": { "type": "choice", "choice": "none", "confidence": 0.85 },
                    "coverage": {
                        "type": "score", "score": 1.6, "levels": 3, "normalized": 0.8, "confidence": 0.4,
                    },
                    "tested": { "type": "noul", "noul": 0.93 },
                },
            }),
        );
        // The rubric travels with the answers, so a later reader knows what was asked, not just what
        // came back.
        assert_eq!(data["questions"], to_value(&request.questions));
        assert_includes(
            &data["inputs"],
            json!([
                {
                    "alias": "implementation",
                    "artifactId": implementation.id,
                    "contentHash": implementation.content_hash,
                    "version": 1,
                },
                { "alias": "report", "artifactId": report.id, "kind": "test-report", "size": report.size },
            ]),
        );
        let state_chars = orrery_js::string::len(&stringify(&request.state));
        assert_eq!(data["stateChars"], json!(state_chars));
        // The judged content is referenced, not copied: the artifact stays bounded.
        assert!(!document.body.contains("Added the export button."));
        assert!(document.body.contains("| conflict | choice | `none` | 0.850 |"));

        // Downstream: the same record on the step result, which the two decisions read.
        let result = step_for(&state, "jev").result.as_ref().unwrap();
        assert_eq!(result.artifact_ids, std::slice::from_ref(&artifact.id));
        assert_includes(&result.data, json!({ "artifactId": artifact.id, "status": "ok" }));
        assert_eq!(choice(&state, "conflict").as_deref(), Some("none"));
        assert_eq!(choice(&state, "tested").as_deref(), Some("yes"));
    });
}

#[test]
fn a_different_answer_takes_a_different_route_the_model_never_picks_the_edge() {
    local(async {
        let mut body = good_answers();
        body["answers"]["conflict"] = json!({
            "type": "choice",
            "choice": "major",
            "probabilities": { "none": 0.1, "minor": 0.2, "major": 0.7 },
            "confidence": 0.55,
        });
        let state = answered(body).await;
        completed(&state);
        assert_includes(&state.run, json!({ "outcome": "failure" }));
        assert_eq!(ended_at(&state), Some("disagree"));
    });
}

/// #309
#[test]
fn routes_on_a_nested_answer_through_the_artifact_itself_a_dotted_field_on_an_artifact_source() {
    local(async {
        // The decision names the evaluation artifact and a path into its data, not the node that
        // produced it, so it survives the node being renamed or the artifact coming from elsewhere.
        let yaml = with(
            &routed(),
            r#"source: { kind: expression, expr: "steps.jev.result.data.answers.conflict.choice" }"#,
            "source: { kind: artifact, artifact: jev, field: answers.conflict.choice }",
        );
        let h = JevTestHarness::new(&yaml, asking(&ScriptedJevProvider::answering(good_answers())));
        let state = h.run("routed", ACCEPTANCE).await;
        completed(&state);
        assert_eq!(ended_at(&state), Some("agree"));
        assert_eq!(choice(&state, "conflict").as_deref(), Some("none"));
        let events = h.orchestrator.stores().events.read(&state.run.id).await.unwrap();
        let mut events = events.iter();
        let resolved = events.find(|event| event.event_type().as_str() == "decision.resolved");
        assert_includes(
            resolved.unwrap(),
            json!({ "payload": { "choice": "none", "source": "artifact:jev.answers.conflict.choice" } }),
        );

        // A path that reaches nothing is an unanswered decision, which a defaultOption catches and
        // nothing else does.
        let missing = with(&yaml, "field: answers.conflict.choice", "field: answers.nothing.choice");
        let state = judged(&missing, &ScriptedJevProvider::answering(good_answers())).await;
        failed_saying(&state, "decision 'conflict' produced 'undefined'");
        let defaulted = with(
            &missing,
            "options: [none, minor, major]",
            "options: [none, minor, major]\n    defaultOption: major",
        );
        let state = judged(&defaulted, &ScriptedJevProvider::answering(good_answers())).await;
        completed(&state);
        assert_eq!(ended_at(&state), Some("disagree"));
    });
}

/// #308
#[test]
fn checks_a_nodes_fields_when_the_workflow_is_validated_before_any_agent_has_run() {
    let executors = NodeExecutorRegistry::new();
    register_jev_eval(&executors, asking(&ScriptedJevProvider::new([])));
    let check = |yaml: &str| -> ValidationResult {
        let context = ValidationContext {
            validate_custom_node: Some(Rc::new(|node| executors.validate_node(node))),
            ..ValidationContext::default()
        };
        validate_workflow(&parse_workflow(yaml, "workflow").unwrap(), &context)
    };

    let good = check(&routed());
    assert_eq!(good.errors, []);
    // The harness's seed node is registered by the test plugin, not here: the validator says so and
    // moves on.
    let warned: Vec<_> = good.warnings.iter().map(|warning| warning.path.as_str()).collect();
    assert_eq!(warned, ["workflow(routed).nodes.impl", "workflow(routed).nodes.tests"]);
    let warning = &good.warnings[0].message;
    assert!(
        warning.contains("no executor is registered for 'custom:seed'"),
        "{warning}"
    );

    let no_rubric = check(&with(&routed(), RUBRIC, ""));
    assert!(!no_rubric.ok);
    let [error] = &no_rubric.errors[..] else {
        panic!("{:?}", no_rubric.errors)
    };
    assert_eq!(error.path, "workflow(routed).nodes.jev.rubric");

    let alias = check(&with(&routed(), PINNED, "model: jev-latest"));
    assert_eq!(
        to_value(&alias.errors),
        json!([{
            "path": "workflow(routed).nodes.jev.model",
            "message": "model 'jev-latest' is an alias; pin a version such as jev-1.13.0",
        }])
    );

    let bad_option = check(&with(&routed(), "none: \"The two agree", "no way: \"The two agree"));
    assert!(!bad_option.ok);
    let path = &bad_option.errors[0].path;
    let criteria = regexp!(r"^workflow\(routed\)\.nodes\.jev\.questions\.conflict\.criteria");
    assert!(criteria.test(path), "{path}");
}

#[test]
fn rejects_a_response_whose_answers_are_not_the_questions_asked_and_records_nothing() {
    local(async {
        let mut body = good_answers();
        let answers = body["answers"].as_object_mut().unwrap();
        answers.shift_remove("tested");
        answers.insert("extra".to_owned(), json!({ "type": "noul", "noul": 0.5 }));
        let state = answered(body).await;
        failed(
            &state,
            json!({
                "code": "JEV_RESPONSE_INVALID",
                "details": {
                    "problems": ["answers.tested: missing", "answers.extra: not a question that was asked"],
                },
            }),
        );
        assert!(artifacts_of_kind(&state, "evaluation").is_empty());
        let step = step_for(&state, "jev");
        assert_eq!(step.attempt, 1); // not retryable
        // The request was answered, so nothing is claimed about its effect: it waits for review (#357).
        waits_for_review(step);
    });
}

#[test]
fn refuses_a_choice_outside_the_options_even_when_max_attempts_would_allow_a_retry() {
    local(async {
        let mut body = good_answers();
        body["answers"]["conflict"]["choice"] = json!("unsure");
        let yaml = with(&routed(), PINNED, "model: jev-1.13.0\n    maxAttempts: 3");
        let script = [Scripted::Body(body), Scripted::Body(good_answers())];
        let provider = ScriptedJevProvider::new(script);
        let state = judged(&yaml, &provider).await;
        failed_saying(&state, "choice 'unsure' is not one of [none, minor, major]");
        assert_eq!(provider.asked(), 1);
    });
}

#[test]
fn fails_on_a_model_other_than_the_one_pinned() {
    local(async {
        let mut body = good_answers();
        body["model"] = json!("jev-1.14.0");
        let state = answered(body).await;
        failed(
            &state,
            json!({
                "code": "JEV_MODEL_MISMATCH",
                "details": { "requested": "jev-1.13.0", "resolved": "jev-1.14.0" },
            }),
        );
        waits_for_review(step_for(&state, "jev"));
    });
}

/// #357
#[test]
fn repeats_a_sent_request_only_when_the_node_is_marked_repeatable() {
    local(async {
        let yaml = with(&routed(), PINNED, "model: jev-1.13.0\n    maxAttempts: 2");
        let flaky = failing_once("HTTP 429", true, 429);
        let state = judged(&yaml, &flaky).await;
        failed(&state, json!({ "code": "JEV_PROVIDER" }));
        assert_eq!(flaky.asked(), 1);
        let step = step_for(&state, "jev");
        assert_eq!(step.attempt, 1);
        assert_eq!(to_value(step).get("noEffect"), None);
    });
}

fn repeatable() -> String {
    let twice = "model: jev-1.13.0\n    maxAttempts: 2\n    repeatable: true";
    with(&routed(), PINNED, twice)
}

/// #357
#[test]
fn repeatable_permits_repeats_within_the_budget_but_claims_no_effect_once_it_is_spent() {
    local(async {
        let busy = [throws("HTTP 429", true, 429), throws("HTTP 429", true, 429)];
        let busy = ScriptedJevProvider::new(busy);
        let state = judged(&repeatable(), &busy).await;
        assert_eq!(state.run.status.as_str(), "failed");
        assert_eq!(busy.asked(), 2);
        let steps = state.step_order.iter().map(|id| &state.steps[id]);
        let attempts: Vec<_> = steps.filter(|step| step.node_id == "jev").collect();
        let numbers: Vec<_> = attempts.iter().map(|step| step.attempt).collect();
        assert_eq!(numbers, [1, 2]);
        for step in &attempts {
            assert_eq!(to_value(step).get("noEffect"), None);
        }
        assert!(needs_effect_review(attempts[1]));
    });
}

#[test]
fn retries_a_retryable_provider_failure_within_max_attempts_and_gives_up_on_a_non_retryable_one() {
    local(async {
        let flaky = failing_once("HTTP 429", true, 429);
        let state = judged(&repeatable(), &flaky).await;
        completed(&state);
        assert_eq!(flaky.asked(), 2);
        assert_eq!(step_for(&state, "jev").attempt, 2);

        let denied = failing_once("HTTP 401: Missing or invalid API key", false, 401);
        let state = judged(&repeatable(), &denied).await;
        failed(&state, json!({ "code": "JEV_PROVIDER", "details": { "status": 401 } }));
        assert_eq!(denied.asked(), 1);
    });
}

#[test]
fn fails_before_calling_the_provider_when_the_state_is_over_the_nodes_bound() {
    local(async {
        let provider = ScriptedJevProvider::answering(good_answers());
        let yaml = with(&routed(), PINNED, "model: jev-1.13.0\n    maxStateChars: 40");
        let state = judged(&yaml, &provider).await;
        failed(
            &state,
            json!({ "code": "JEV_STATE_TOO_LARGE", "details": { "maxStateChars": 40 } }),
        );
        assert_eq!(provider.asked(), 0);
    });
}

#[test]
fn fails_a_run_whose_required_input_is_missing_with_the_engines_own_code() {
    local(async {
        let yaml = with(&routed(), "{ kind: review, required: false }", "{ kind: review }");
        let provider = ScriptedJevProvider::answering(good_answers());
        let state = judged(&yaml, &provider).await;
        failed(&state, json!({ "code": "ARTIFACT_MISSING" }));
        assert_eq!(provider.asked(), 0);
    });
}

#[test]
fn is_workflow_invalid_for_a_malformed_node_or_a_model_alias_without_retrying() {
    local(async {
        let provider = ScriptedJevProvider::answering(good_answers());
        let invalid = json!({ "code": "WORKFLOW_INVALID" });
        let state = judged(&with(&routed(), RUBRIC, ""), &provider).await;
        failed(&state, invalid.clone());
        failed_saying(&state, "rubric");

        let alias = with(&routed(), PINNED, "model: jev-latest\n    maxAttempts: 3");
        let state = judged(&alias, &provider).await;
        failed(&state, invalid.clone());
        failed_saying(&state, "alias; pin a version");
        assert_eq!(step_for(&state, "jev").attempt, 1);

        let bad_option = with(&routed(), "none: \"The two agree", "no way: \"The two agree");
        let state = judged(&bad_option, &provider).await;
        failed(&state, invalid);
        assert_eq!(provider.asked(), 0);
    });
}

#[test]
fn is_jev_not_configured_without_a_key_or_a_model_and_the_plugins_model_is_the_fallback() {
    local(async {
        let unpinned = with(&routed(), "    model: jev-1.13.0\n", "");
        let missing = json!({ "code": "JEV_NOT_CONFIGURED" });
        let run_with = async |options| {
            let h = JevTestHarness::new(&unpinned, options);
            h.run("routed", ACCEPTANCE).await
        };
        let state = run_with(JevEvalOptions {
            env: Some(HashMap::new()),
            ..JevEvalOptions::default()
        })
        .await;
        failed(&state, missing.clone());
        failed_saying(&state, "no model");

        let model = ("ORRERY_JEV_MODEL".to_owned(), "jev-1.13.0".to_owned());
        let state = run_with(JevEvalOptions {
            env: Some(HashMap::from([model])),
            ..JevEvalOptions::default()
        })
        .await;
        failed(&state, missing);
        failed_saying(&state, "TYPESAFE_API_KEY");

        let provider = ScriptedJevProvider::answering(good_answers());
        let state = run_with(JevEvalOptions {
            model: Some("jev-1.13.0".to_owned()),
            ..asking(&provider)
        })
        .await;
        completed(&state);
        assert_eq!(provider.requests.borrow()[0].model, "jev-1.13.0");
    });
}

#[test]
fn on_error_record_keeps_the_run_going_with_an_artifact_that_says_the_question_went_unanswered() {
    local(async {
        let yaml = with(&routed(), PINNED, "model: jev-1.13.0\n    onError: record");
        let yaml = with(
            &yaml,
            "options: [none, minor, major]",
            "options: [none, minor, major, unknown]\n    defaultOption: unknown",
        );
        let provider = ScriptedJevProvider::new([throws("HTTP 529: overloaded", true, 529)]);
        let h = JevTestHarness::new(&yaml, asking(&provider));
        let state = h.run("routed", ACCEPTANCE).await;
        // The step completed, the decision fell to its default, the run took the "disagree" route -
        // never an approval.
        completed(&state);
        assert_eq!(ended_at(&state), Some("disagree"));
        assert_eq!(choice(&state, "conflict").as_deref(), Some("unknown"));
        let step = step_for(&state, "jev");
        assert_eq!(step.status.as_str(), "completed");
        let data = to_value(&step.result.as_ref().unwrap().data);
        assert_includes(
            &data,
            json!({ "status": "failed", "error": { "code": "JEV_PROVIDER", "details": { "status": 529 } } }),
        );
        assert_eq!(data.get("answers"), None);
        let document = h.front_matter(artifacts_of_kind(&state, "evaluation")[0]).await;
        assert_includes(
            &document.data,
            json!({ "status": "failed", "error": { "code": "JEV_PROVIDER" } }),
        );
        assert!(document.body.contains("No answers were recorded"));
    });
}

#[test]
fn keeps_the_credential_out_of_the_artifact_the_result_and_the_error() {
    local(async {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let kept = seen.clone();
        let fetch = async move |request: Request| {
            kept.borrow_mut().push(request);
            Ok(Response::json_of(200, &good_answers()))
        };
        let provider = JevHttpProvider::with_fetch("sk-live-SECRET", Some("https://jev.test/"), Rc::new(fetch));
        let options = JevEvalOptions {
            provider: Some(Rc::new(provider)),
            ..JevEvalOptions::default()
        };
        let h = JevTestHarness::new(&routed(), options);
        let state = h.run("routed", ACCEPTANCE).await;
        completed(&state);
        {
            let seen = seen.borrow();
            assert_eq!(seen[0].url.as_str(), "https://jev.test/v1/systemone");
            let authorization = seen[0].headers.get("authorization");
            assert_eq!(authorization.as_deref(), Some("Bearer sk-live-SECRET"));
        }

        let recorded = h.content(artifacts_of_kind(&state, "evaluation")[0]).await;
        assert!(!format!("{}{recorded}", stringify(&state)).contains("SECRET"));
    });
}

const KEY: &str = "sk-live-SECRET";

/// What a run and its artifacts hold of a good answer with `change`, and how the run went.
async fn answered_with(yaml: &str, key: &str, change: &dyn Fn(&mut Json)) -> (RunState, String) {
    let mut body = good_answers();
    change(&mut body);
    let fetch = async move |_: Request| Ok(Response::json_of(200, &body));
    let options = JevEvalOptions {
        provider: Some(Rc::new(JevHttpProvider::with_fetch(key, None, Rc::new(fetch)))),
        ..JevEvalOptions::default()
    };
    let h = JevTestHarness::new(yaml, options);
    let state = h.run("routed", ACCEPTANCE).await;
    let mut kept = stringify(&state);
    for artifact in state.artifacts.values() {
        kept += &h.content(artifact).await;
    }
    let events = h.orchestrator.stores().events.read(&state.run.id).await.unwrap();
    kept += &stringify(&events);
    assert!(!kept.contains("SECRET"), "{kept}");
    (state, kept)
}

#[test]
fn says_what_is_wrong_with_an_answer_that_repeats_the_key_without_it() {
    type Case = (&'static str, fn(&mut Json));
    let cases: [Case; 7] = [
        ("asked for model 'jev-1.13.0' but 'x-[REDACTED]' answered", |body| {
            body["model"] = json!(format!("x-{KEY}"));
        }),
        ("type is '[REDACTED]', asked for 'noul'", |body| {
            body["answers"]["tested"]["type"] = json!(KEY);
        }),
        ("choice '[REDACTED]' is not one of", |body| {
            body["answers"]["conflict"]["choice"] = json!(KEY);
        }),
        ("choice 'a,[REDACTED]' is not one of", |body| {
            body["answers"]["conflict"]["choice"] = json!(["a", KEY]);
        }),
        ("probabilities cover [[REDACTED]]", |body| {
            body["answers"]["conflict"]["probabilities"] = json!({ KEY: 1 });
        }),
        ("score '[REDACTED]' is not a number", |body| {
            body["answers"]["coverage"]["score"] = json!(KEY);
        }),
        ("answers.[REDACTED]: not a question that was asked", |body| {
            body["answers"][KEY] = json!({});
        }),
    ];
    local(async {
        for (message, change) in cases {
            let (state, kept) = answered_with(&routed(), KEY, &change).await;
            assert_eq!(state.run.status.as_str(), "failed");
            assert!(kept.contains(message), "{message}: {kept}");
            let recording = routed().replace(PINNED, &format!("{PINNED}\n    onError: record"));
            let (state, kept) = answered_with(&recording, KEY, &change).await;
            assert_eq!(artifacts_of_kind(&state, "evaluation").len(), 1);
            assert!(kept.contains(message), "{message}: {kept}");
        }
    });
}

#[test]
fn records_the_texts_of_an_accepted_answer_without_the_key_and_decides_the_same() {
    local(async {
        let change = |body: &mut Json| {
            // A name that holds it goes with its text: it would take the place of the last one.
            body["answers"]["coverage"]["legend"] =
                json!({ "0": format!("None, says {KEY}"), KEY: "All", "[REDACTED]": "Its own" });
        };
        let (state, _) = answered_with(&routed(), KEY, &change).await;
        assert_eq!(ended_at(&state), Some("agree"));
        let coverage = &to_value(&step_for(&state, "jev").result)["data"]["answers"]["coverage"];
        assert_eq!(coverage["score"], json!(1.6));
        assert_eq!(
            coverage["legend"],
            json!({ "0": "None, says [REDACTED]", "[REDACTED]": "Its own" })
        );
    });
}

#[test]
fn takes_no_model_for_the_pinned_one_because_the_key_is_hidden_in_its_name() {
    local(async {
        let pinned = with(&routed(), PINNED, "model: \"jev-[REDACTED]\"");
        let change = |body: &mut Json| body["model"] = json!(format!("jev-{KEY}"));
        let (state, _) = answered_with(&pinned, KEY, &change).await;
        let message = "asked for model 'jev-[REDACTED]' but 'jev-[REDACTED]' answered";
        failed(&state, json!({ "code": "JEV_MODEL_MISMATCH", "message": message }));
    });
}

#[test]
fn leaves_the_questions_own_words_when_a_server_that_wants_no_key_was_given_one_of_them() {
    local(async {
        let change = |body: &mut Json| body["answers"]["coverage"]["legend"] = json!({ "0": "none of them" });
        let (state, _) = answered_with(&routed(), "none", &change).await;
        assert_eq!(ended_at(&state), Some("agree"));
        let data = &to_value(&step_for(&state, "jev").result)["data"];
        let answers = json!({
            "conflict": { "choice": "none", "probabilities": { "none": 0.9 } },
            "coverage": { "legend": { "0": "[REDACTED] of them" } },
        });
        assert_includes(data, json!({ "answers": answers }));
        let wrong = |body: &mut Json| {
            body["answers"]["conflict"]["probabilities"] = json!({ "none": 1, "none of them": 0 });
        };
        let (state, _) = answered_with(&routed(), "none", &wrong).await;
        failed_saying(
            &state,
            "probabilities cover [none, [REDACTED] of them], expected [major, minor, none]",
        );
    });
}
