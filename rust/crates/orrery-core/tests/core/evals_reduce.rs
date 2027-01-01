//! Folding an experiment's journal (#2466): what may follow what, and the state it leaves. Port of
//! packages/core/test/evals-reduce-2466.test.ts.

use orrery_core::evals::{ExperimentFold, ExperimentRefusal, experiment_refusal, plan_eval_trials, reduce_experiment};
use orrery_js::json::{self, to_value};
use orrery_model::evals::ExperimentState;
use orrery_model::{EVAL_EVENT_SCHEMA, EVAL_SUITE_SCHEMA, EvalEvent, EvalSuite};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const ID: &str = "exp_01JF0000000000000000000000";
const ONE: &str = "one.baseline.1";
const TWO: &str = "two.baseline.1";

fn digest() -> String {
    format!("sha256:{}", "a".repeat(64))
}

fn suite() -> EvalSuite {
    let suite = json!({
        "id": "greets",
        "target": { "workflow": "hello" },
        "cases": [
            { "id": "one", "graders": [{ "id": "polite", "type": "text", "artifact": "note", "contains": "please" }] },
            { "id": "two" },
        ],
        "repeats": 1,
        "graders": [{ "id": "done", "type": "outcome" }],
    });
    json::from_value(EVAL_SUITE_SCHEMA.parse(&suite).expect("a suite")).expect("a suite")
}

fn created() -> Value {
    let suite = suite();
    json!({
        "type": "experiment.created",
        "suite": to_value(&suite),
        "pins": {
            "suiteRevision": digest(),
            "workflows": { "baseline": { "id": "hello", "version": "1", "revision": digest() } },
        },
        "trials": to_value(&plan_eval_trials(&suite)),
    })
}

/// The creation with other trials.
fn planned(trials: Value) -> Value {
    let mut created = created();
    created["trials"] = trials;
    created
}

/// `value` with some fields more, or others.
fn with(mut value: Value, more: Value) -> Value {
    let Value::Object(more) = more else {
        panic!("not an object")
    };
    value.as_object_mut().expect("an object").extend(more);
    value
}

fn started(trial: &str, run: &str) -> Value {
    json!({ "type": "trial.started", "trialId": trial, "attempt": 1, "runId": run })
}

fn again(trial: &str, run: &str) -> Value {
    with(started(trial, run), json!({ "attempt": 2 }))
}

fn usd(amount: f64) -> Value {
    json!({ "costs": [{ "currency": "USD", "amount": amount }], "costComplete": true })
}

fn finished(trial: &str, more: Value) -> Value {
    let mut event = json!({ "type": "trial.finished", "trialId": trial, "attempt": 1, "status": "finished" });
    if more.get("status").is_none() {
        event["outcome"] = json!("success");
    }
    with(event, more)
}

fn graded(trial: &str, round: i64, graders: &[&str]) -> Value {
    let grade = |id: &&str| json!({ "graderId": id, "verdict": "pass", "reason": format!("round {round}") });
    let grades: Vec<Value> = graders.iter().map(grade).collect();
    json!({ "type": "trial.graded", "trialId": trial, "attempt": 1, "round": round, "grades": grades })
}

fn ended(outcome: &str) -> Value {
    json!({ "type": "experiment.ended", "outcome": outcome })
}

fn cancelling(principal: &str) -> Value {
    json!({ "type": "experiment.cancelling", "actor": { "principalId": principal } })
}

fn at(seq: usize) -> String {
    format!("2026-12-25T00:00:{seq:02}.000Z")
}

fn journal(inputs: &[Value]) -> Vec<EvalEvent> {
    let events = inputs.iter().enumerate().map(|(seq, input)| {
        let common = json!({ "v": 1, "experimentId": ID, "seq": seq, "at": at(seq) });
        let event = EVAL_EVENT_SCHEMA.parse(&with(input.clone(), common)).expect("an event");
        json::from_value(event).expect("an event")
    });
    events.collect()
}

fn fold(inputs: &[Value]) -> ExperimentState {
    reduce_experiment(&journal(inputs)).expect("folded").expect("a state")
}

/// Why the last of `inputs` is refused; the ones before it must apply.
fn refusal(inputs: &[Value]) -> Option<ExperimentRefusal> {
    let events = journal(inputs);
    let (last, before) = events.split_last().expect("an event");
    let mut replay = ExperimentFold::new(ID);
    for event in before {
        replay.apply(event).expect("applies");
    }
    let state = replay.state().cloned();
    let error = replay.apply(last).err()?;
    assert_eq!(replay.state(), state.as_ref());
    experiment_refusal(&error)
}

const EVENT: Option<ExperimentRefusal> = Some(ExperimentRefusal::Event);
const TRIAL: Option<ExperimentRefusal> = Some(ExperimentRefusal::Trial);
const ENDED: Option<ExperimentRefusal> = Some(ExperimentRefusal::Ended);

#[test]
fn is_nothing_before_it_is_created_and_then_holds_the_plan_with_every_trial_waiting() {
    assert_eq!(reduce_experiment(&[]).expect("folded"), None);
    let state = to_value(&fold(&[created()]));
    assert_eq!(state["experimentId"], ID);
    assert_eq!(state["createdAt"], json!(at(0)));
    assert_eq!(state["suite"]["id"], "greets");
    let ids: Vec<&Value> = (0..2).map(|i| &state["trials"][i]["plan"]["trialId"]).collect();
    assert_eq!(ids, [ONE, TWO]);
    for i in 0..2 {
        let trial = &state["trials"][i];
        assert_eq!((&trial["attempt"], &trial["round"]), (&json!(0), &json!(0)));
        assert_eq!(trial["grades"], json!([]));
    }
    assert_eq!((&state["spent"], &state["seq"]), (&json!([]), &json!(0)));
}

#[test]
fn follows_trials_to_their_end() {
    let state = to_value(&fold(&[
        created(),
        started(ONE, "run_1"),
        started(TWO, "run_2"),
        finished(
            TWO,
            json!({ "status": "timed-out", "reason": "ran out of time", "durationMs": 900 }),
        ),
        finished(ONE, json!({ "usage": usd(1.0) })),
        graded(ONE, 1, &["done", "polite"]),
        ended("completed"),
    ]));
    let one = &state["trials"][0];
    assert_eq!(one["runId"], "run_1");
    assert_eq!((&one["startedAt"], &one["finishedAt"]), (&json!(at(1)), &json!(at(4))));
    assert_eq!(
        (&one["status"], &one["outcome"]),
        (&json!("finished"), &json!("success"))
    );
    assert_eq!(one["round"], 1);
    assert_eq!(one["grades"].as_array().map(Vec::len), Some(2));
    let two = &state["trials"][1];
    assert_eq!(two["runId"], "run_2");
    assert_eq!((&two["startedAt"], &two["finishedAt"]), (&json!(at(2)), &json!(at(3))));
    assert_eq!(
        (&two["status"], &two["reason"]),
        (&json!("timed-out"), &json!("ran out of time"))
    );
    assert_eq!(state["ended"], json!({ "at": at(6), "outcome": "completed" }));
    assert_eq!(state["seq"], 6);
}

#[test]
fn starts_a_trial_once_more_only_when_it_never_ran_and_forgets_the_first_attempts_result() {
    let failed = finished(
        ONE,
        json!({ "status": "not-run", "reason": "signed out", "durationMs": 5, "usage": usd(1.0) }),
    );
    let state = to_value(&fold(&[
        created(),
        started(ONE, "run_1"),
        failed.clone(),
        again(ONE, "run_2"),
    ]));
    let trial = &state["trials"][0];
    assert_eq!(
        *trial,
        json!({
            "plan": trial["plan"],
            "attempt": 2,
            "runId": "run_2",
            "startedAt": at(3),
            "round": 0,
            "grades": [],
        })
    );
    assert_eq!(state["spent"], json!([{ "currency": "USD", "amount": 1 }]));

    let first = || [created(), started(ONE, "run_1")];
    let after = |more: &[Value]| refusal(&[&first()[..], more].concat());
    assert_eq!(after(&[started(ONE, "run_2")]), TRIAL);
    assert_eq!(after(&[again(ONE, "run_2")]), TRIAL);
    assert_eq!(after(&[finished(ONE, json!({})), again(ONE, "run_2")]), TRIAL);
    assert_eq!(after(&[failed, started(ONE, "run_2")]), TRIAL);
    assert_eq!(refusal(&[created(), again(ONE, "run_1")]), TRIAL);
}

#[test]
fn never_gives_two_trials_one_run_also_not_a_run_an_earlier_attempt_had() {
    assert_eq!(
        refusal(&[created(), started(ONE, "run_1"), started(TWO, "run_1")]),
        EVENT
    );
    assert_eq!(
        refusal(&[
            created(),
            started(ONE, "run_1"),
            finished(ONE, json!({ "status": "not-run" })),
            again(ONE, "run_2"),
            started(TWO, "run_1"),
        ]),
        EVENT
    );
}

#[test]
fn finishes_only_a_running_trial() {
    let done = || finished(ONE, json!({}));
    assert_eq!(refusal(&[created(), done()]), TRIAL);
    let other = finished(ONE, json!({ "attempt": 2 }));
    assert_eq!(refusal(&[created(), started(ONE, "run_1"), other]), TRIAL);
    assert_eq!(refusal(&[created(), started(ONE, "run_1"), done(), done()]), TRIAL);
}

#[test]
fn grades_a_finished_trial_in_rounds_the_latest_counting_also_after_the_end() {
    let ran = [created(), started(ONE, "run_1"), finished(ONE, json!({}))];
    let after = |more: &[Value]| [&ran[..], more].concat();
    let state = to_value(&fold(&after(&[
        graded(ONE, 1, &["done", "polite"]),
        ended("cancelled"),
        graded(ONE, 2, &["done"]),
    ])));
    let trial = &state["trials"][0];
    assert_eq!(trial["round"], 2);
    assert_eq!(
        trial["grades"],
        json!([{ "graderId": "done", "verdict": "pass", "reason": "round 2" }])
    );

    assert_eq!(refusal(&after(&[graded(ONE, 2, &["done"])])), TRIAL);
    let twice = [graded(ONE, 1, &["done"]), graded(ONE, 1, &["done"])];
    assert_eq!(refusal(&after(&twice)), TRIAL);
    assert_eq!(refusal(&after(&[graded(ONE, 1, &["done", "done"])])), EVENT);
    assert_eq!(refusal(&after(&[graded(ONE, 1, &["other"])])), EVENT);
    assert_eq!(
        refusal(&[created(), started(ONE, "run_1"), graded(ONE, 1, &["done"])]),
        TRIAL
    );
    // `polite` is the other case's own grader.
    let two = [
        created(),
        started(TWO, "run_1"),
        finished(TWO, json!({})),
        graded(TWO, 1, &["polite"]),
    ];
    assert_eq!(refusal(&two), EVENT);
    let stopped = finished(ONE, json!({ "status": "needs-person" }));
    assert_eq!(
        refusal(&[created(), started(ONE, "run_1"), stopped, graded(ONE, 1, &["done"])]),
        TRIAL
    );
}

#[test]
fn counts_all_that_was_spent_every_attempt_and_every_round_of_judging_by_currency() {
    let judged = |round: i64, currency: &str| {
        let usage = json!({ "costs": [{ "currency": currency, "amount": 0.5 }], "costComplete": true });
        let judge = json!({ "agentId": "claude", "rubricRevision": digest(), "usage": usage });
        json!({
            "type": "trial.graded",
            "trialId": ONE,
            "attempt": 2,
            "round": round,
            "grades": [{ "graderId": "done", "verdict": "pass", "reason": "ok", "judge": judge }],
        })
    };
    let state = fold(&[
        created(),
        started(ONE, "run_1"),
        finished(ONE, json!({ "status": "not-run", "usage": usd(1.0) })),
        again(ONE, "run_2"),
        finished(ONE, json!({ "attempt": 2, "usage": usd(2.0) })),
        judged(1, "USD"),
        judged(2, "EUR"),
    ]);
    assert_eq!(
        to_value(&state.spent),
        json!([{ "currency": "USD", "amount": 3.5 }, { "currency": "EUR", "amount": 0.5 }])
    );
}

#[test]
fn ends_with_no_trial_left_running_and_is_completed_only_when_every_trial_was_taken_to_its_end() {
    let state = to_value(&fold(&[created(), ended("cost-limit")]));
    assert_eq!(state["ended"]["outcome"], "cost-limit");
    let running = [created(), started(ONE, "run_1"), ended("cancelled")];
    assert_eq!(refusal(&running), TRIAL);
    let early = [
        created(),
        started(ONE, "run_1"),
        finished(ONE, json!({})),
        ended("completed"),
    ];
    assert_eq!(refusal(&early), TRIAL);
    assert_eq!(refusal(&[created(), ended("cancelled"), started(ONE, "run_1")]), ENDED);
    assert_eq!(refusal(&[created(), ended("cancelled"), ended("cancelled")]), ENDED);
}

#[test]
fn starts_nothing_once_somebody_asked_it_to_stop_and_lets_what_is_running_end() {
    assert_eq!(
        refusal(&[created(), cancelling("a"), started(ONE, "run_1")]),
        Some(ExperimentRefusal::Cancelling)
    );
    let state = to_value(&fold(&[
        created(),
        started(ONE, "run_1"),
        cancelling("a"),
        cancelling("b"),
        finished(ONE, json!({ "status": "cancelled" })),
        ended("cancelled"),
    ]));
    // The first to ask is who it was.
    assert_eq!(
        state["cancelling"],
        json!({ "at": at(2), "actor": { "principalId": "a" } })
    );
    assert_eq!(state["ended"]["outcome"], "cancelled");
    assert_eq!(refusal(&[created(), ended("cancelled"), cancelling("a")]), ENDED);
}

#[test]
fn refuses_a_second_creation_anything_before_the_first_and_a_plan_that_is_not_the_suites() {
    assert_eq!(refusal(&[created(), created()]), Some(ExperimentRefusal::Exists));
    assert_eq!(refusal(&[started(ONE, "run_1")]), Some(ExperimentRefusal::Missing));
    assert_eq!(refusal(&[created(), started("three.baseline.1", "run_1")]), EVENT);
    let trials = created()["trials"].clone();
    let (first, second) = (&trials[0], &trials[1]);
    assert_eq!(refusal(&[planned(json!([first, first]))]), EVENT);
    // The other case's trial is left out.
    assert_eq!(refusal(&[planned(json!([first]))]), EVENT);
    assert_eq!(refusal(&[planned(json!([second, first]))]), None);
    for other in [
        json!({ "trialId": TWO }),
        json!({ "trialId": "one.baseline.2", "repeat": 2 }),
        json!({ "trialId": "six.baseline.1", "caseId": "six" }),
    ] {
        assert_eq!(refusal(&[planned(json!([with(first.clone(), other)]))]), EVENT);
    }
}

#[test]
fn refuses_a_gap_in_the_sequence_and_another_experiments_event() {
    let events = journal(&[created(), started(ONE, "run_1")]);
    let other = |more: Value| -> Vec<EvalEvent> {
        let second = json::from_value(with(to_value(&events[1]), more)).expect("an event");
        vec![events[0].clone(), second]
    };
    let gap = reduce_experiment(&other(json!({ "seq": 2 }))).expect_err("refused");
    assert!(gap.message().contains("expected seq 1"), "{gap}");
    let id = "exp_01JF0000000000000000000001";
    let foreign = reduce_experiment(&other(json!({ "experimentId": id }))).expect_err("refused");
    assert!(foreign.message().contains("belongs to"), "{foreign}");
}
