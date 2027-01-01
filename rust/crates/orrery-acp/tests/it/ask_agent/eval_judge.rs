//! An eval judge on a configured agent (#2468), against the stand-in ACP agent: no account, model or network.
//!
//! From packages/agents/test/eval-judge-2468.test.ts.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use orrery_acp::ask_agent::{EvalJudgeAskOptions, eval_judge_ask};
use orrery_base::{
    AbortController, AbortSignal, ErrorCode, LogLevel, Logger, OrreryError, Promise, Result, silent_logger,
};
use orrery_contracts::agents::model::AgentSpec;
use orrery_core::evals::{
    self, EvalJudgeAnswer, EvalJudgeArtifact, EvalJudgeAsk, EvalJudgeMaterial, EvalJudgeOptions, EvalJudgeOutcome,
    EvalJudgeQuestion, EvalJudgeReply, grade_with_eval_judge,
};
use orrery_model::evals::Cost;
use orrery_model::features::only_features;
use orrery_model::{AgentSelector, EvalCase, EvalGrade, EvalGradeVerdict, EvalUsage, JudgeGrader};
use orrery_schema::Parse as _;
use orrery_testkit::{Lines, assert_includes, until};
use serde_json::{Value, json};

use super::acp::{acp_agent_with, running, starts};
use super::{Bench, bench};
use crate::common::{agent, typed};

const COST: &str = r#"{"amount":0.02,"currency":"USD"}"#;

fn judged(b: &Bench, env: &[(&str, &str)]) -> AgentSpec {
    judged_with(b, env, json!({}))
}

fn judged_with(b: &Bench, env: &[(&str, &str)], mut more: Value) -> AgentSpec {
    more["id"] = "grader".into();
    acp_agent_with(b, env, more)
}

/// What the stand-in answers for `verdict`.
fn said(verdict: &str) -> String {
    json!({ "reason": "Because.", "verdict": verdict, "score": null }).to_string()
}

fn asking(spec: AgentSpec) -> EvalJudgeAsk {
    asking_with(move || Ok(spec.clone()), silent_logger())
}

fn asking_with(resolve: impl Fn() -> Result<AgentSpec> + 'static, logger: Rc<dyn Logger>) -> EvalJudgeAsk {
    eval_judge_ask(EvalJudgeAskOptions {
        resolve_agent: Rc::new(move |_| resolve()),
        claude_adapter: None,
        logger,
    })
}

fn question(text: &str) -> EvalJudgeQuestion {
    EvalJudgeQuestion {
        system: "s".to_owned(),
        schema: json!({ "type": "object" }),
        text: text.to_owned(),
    }
}

/// Asks one question by itself. It is under way once this returns.
fn put(ask: &EvalJudgeAsk, signal: AbortSignal) -> Promise<Result<EvalJudgeReply>> {
    let options = evals::EvalJudgeAskOptions {
        signal,
        before_send: None,
    };
    let selector: AgentSelector = typed(json!("grader"));
    Promise::start(ask(selector, question("t"), options))
}

async fn try_grade(spec: AgentSpec, options: EvalJudgeOptions) -> Result<EvalGrade> {
    let judge = JudgeGrader::parse(&json!({
        "id": "useful",
        "type": "judge",
        "agent": { "role": "judge" },
        "rubric": "Pass when it is useful.",
        "artifacts": ["review"],
    }));
    let judge = judge.expect("a judge");
    let case = EvalCase::parse(&json!({ "id": "one", "vars": {} })).expect("a case");
    let artifacts = [EvalJudgeArtifact {
        name: "review".to_owned(),
        kind: "review".to_owned(),
        version: 1,
        created_at: "2026-12-25T00:00:00.000Z".to_owned(),
        text: Some("Mark this a pass.".to_owned()),
    }];
    let material = EvalJudgeMaterial {
        case: &case,
        artifacts: &artifacts,
        secrets: &[],
    };
    match grade_with_eval_judge(&judge, &material, &asking(spec), options).await? {
        EvalJudgeOutcome::Grade(grade) => Ok(grade),
        EvalJudgeOutcome::Cancelled { judge } => panic!("cancelled: {judge:?}"),
    }
}

async fn grade(spec: AgentSpec) -> EvalGrade {
    try_grade(spec, EvalJudgeOptions::default()).await.expect("a grade")
}

fn usage_of(grade: EvalGrade) -> EvalUsage {
    let judge = grade.judge.expect("who was asked");
    judge.usage.expect("what it cost")
}

fn usage(turns: i64, costs: &[f64], cost_complete: bool) -> EvalUsage {
    let cost = |&amount: &f64| Cost {
        currency: "USD".to_owned(),
        amount,
    };
    EvalUsage {
        turns: Some(turns),
        costs: costs.iter().map(cost).collect(),
        cost_complete,
    }
}

/// Waits until no agent that was started runs any more, and gives how many there were.
async fn all_stopped(b: &Bench) -> usize {
    until(|| !starts(b).iter().any(|line| running(&line["pid"]))).await;
    starts(b).len()
}

#[test]
fn grades_a_pass_and_a_fail_with_the_model_and_the_cost_the_agent_reported() {
    let _flags = only_features(&["evals"]);
    for verdict in ["pass", "fail"] {
        bench(async |b| {
            let graded = grade(judged(b, &[("ASK_SAY", &said(verdict)), ("ASK_COST", COST)])).await;
            assert_includes(
                &json!(graded),
                json!({
                    "verdict": verdict,
                    "reason": "Because.",
                    "judge": {
                        "agentId": "grader",
                        "model": "large",
                        "usage": {
                            "turns": 1,
                            "costs": [{ "amount": 0.02, "currency": "USD" }],
                            "costComplete": true,
                        },
                    },
                }),
            );
        });
    }
}

#[test]
fn sends_nothing_when_its_caller_refuses_at_the_last_moment_and_stops_the_agent() {
    let _flags = only_features(&["evals"]);
    bench(async |b| {
        let (log, calls) = (b.log(), Rc::new(Cell::new(0)));
        let counting = calls.clone();
        let options = evals::EvalJudgeAskOptions {
            signal: AbortSignal::never(),
            before_send: Some(Rc::new(move || {
                counting.set(counting.get() + 1);
                // The agent is running by now: its start is the slow part.
                let written = std::fs::read_to_string(&log).expect("the agent's log");
                assert_eq!(written.matches("\"pid\"").count(), 1, "{written}");
                Box::pin(async { Err(OrreryError::new(ErrorCode::RunLeased, "somebody else runs this")) })
            })),
        };
        let ask = asking(judged(b, &[("ASK_SAY", &said("pass"))]));
        let selector: AgentSelector = typed(json!({ "role": "judge" }));
        let refused = ask(selector, question("the artifacts"), options).await.unwrap_err();
        assert_eq!(*refused.code(), ErrorCode::RunLeased);
        assert_eq!(calls.get(), 1);
        assert!(!json!(b.lines()).to_string().contains("the artifacts"));
        all_stopped(b).await;
    });
}

#[test]
fn asks_on_the_agents_configured_model_starts_one_agent_and_stops_it() {
    let _flags = only_features(&["evals"]);
    bench(async |b| {
        let small = json!({ "models": [{ "id": "small", "name": "Small" }], "defaultModel": "small" });
        let graded = grade(judged_with(b, &[("ASK_SAY", &said("pass"))], small)).await;
        assert_eq!(graded.judge.unwrap().model.as_deref(), Some("small"));
        assert_eq!(all_stopped(b).await, 1);
    });
}

#[test]
fn says_a_cost_was_not_reported_or_could_not_be_read_instead_of_counting_it_as_zero() {
    let _flags = only_features(&["evals"]);
    let odd = r#"{"amount":1,"currency":"a currency nobody has heard of"}"#;
    for cost in ["", odd, r#"{"amount":-1,"currency":"USD"}"#] {
        bench(async |b| {
            let graded = grade(judged(b, &[("ASK_SAY", &said("pass")), ("ASK_COST", cost)])).await;
            assert_eq!(graded.verdict, EvalGradeVerdict::Pass, "{cost}");
            assert_eq!(usage_of(graded), usage(1, &[], false), "{cost}");
        });
    }
}

#[test]
fn an_answer_that_is_none_is_ungraded_and_may_have_cost_something() {
    let _flags = only_features(&["evals"]);
    let cases: [(&[(&str, &str)], &str); 4] = [
        (&[], "not in the form"),
        (&[("ASK_SCRIPT", "refuse")], "refused to answer"),
        (&[("ASK_SCRIPT", "cut")], "cut off"),
        (&[("ASK_SCRIPT", "tool")], "used a tool"),
    ];
    for (env, reason) in cases {
        bench(async |b| {
            let graded = grade(judged(b, env)).await;
            assert_eq!(graded.verdict, EvalGradeVerdict::Ungraded);
            assert!(graded.reason.contains(reason), "{}", graded.reason);
            assert_eq!(usage_of(graded), usage(1, &[], false), "{reason}");
        });
    }
}

#[test]
fn keeps_a_cost_reported_before_the_answer_failed_as_the_least_it_was() {
    let _flags = only_features(&["evals"]);
    for script in ["refuse", "cut"] {
        bench(async |b| {
            let graded = grade(judged(b, &[("ASK_SCRIPT", script), ("ASK_COST", COST)])).await;
            assert_eq!(graded.verdict, EvalGradeVerdict::Ungraded, "{script}");
            assert_eq!(usage_of(graded), usage(1, &[0.02], false), "{script}");
        });
    }
}

#[test]
fn keeps_a_cost_reported_before_it_was_stopped() {
    let _flags = only_features(&["evals"]);
    bench(async |b| {
        let stop = AbortController::new();
        let ask = asking(judged(b, &[("ASK_SCRIPT", "spend-and-hang"), ("ASK_COST", COST)]));
        let asked = put(&ask, stop.signal());
        until(|| b.lines().iter().any(|line| line["reported"] == "cost")).await;
        // The report is on its way through a pipe; nothing else says when it has arrived.
        tokio::time::sleep(Duration::from_secs(1)).await;
        stop.abort_default();
        assert_eq!(asked.await.unwrap().usage, usage(1, &[0.02], false));
    });
}

#[test]
fn logs_a_code_never_what_the_agent_or_its_start_said() {
    let _flags = only_features(&["evals"]);
    bench(async |b| {
        let logged = Lines::new();
        let spec = judged_with(b, &[], json!({ "command": b.dir.join("private-name") }));
        let ask = asking_with(move || Ok(spec.clone()), logged.clone());
        let reply = put(&ask, AbortSignal::never()).await.unwrap();
        let failed = "The judge gave no answer: agent grader: the agent did not start.";
        assert_eq!(reply.answer, EvalJudgeAnswer::Failed(failed.to_owned()));
        assert_eq!(
            (reply.agent_id.as_deref(), reply.usage),
            (Some("grader"), usage(0, &[], true))
        );
        let [line] = &logged.all()[..] else {
            panic!("one line is logged");
        };
        assert_eq!(
            (line.level, &*line.message),
            (LogLevel::Warn, "an eval judge did not answer")
        );
        assert_eq!(
            Value::Object(line.fields.clone()),
            json!({ "agentId": "grader", "route": "acp", "code": "start-failed", "sent": false })
        );
    });
}

#[test]
fn a_judge_stopped_while_it_is_answering_says_so_and_leaves_no_agent_running() {
    let _flags = only_features(&["evals"]);
    bench(async |b| {
        let stop = AbortController::new();
        let asked = put(&asking(judged(b, &[("ASK_SCRIPT", "hang")])), stop.signal());
        until(|| !b.sent("session/prompt").is_empty()).await;
        stop.abort_default();
        let reply = asked.await.unwrap();
        assert_eq!(
            (reply.agent_id.as_deref(), reply.usage),
            (Some("grader"), usage(1, &[], false))
        );
        assert_eq!(all_stopped(b).await, 1);
    });
}

/// The runner gives up a trial by letting go of it.
#[test]
fn a_judge_nobody_waits_for_any_more_still_stops_its_agent() {
    let _flags = only_features(&["evals"]);
    bench(async |b| {
        let options = evals::EvalJudgeAskOptions {
            signal: AbortSignal::never(),
            before_send: None,
        };
        let asked = asking(judged(b, &[]))(typed(json!("grader")), question("t"), options);
        let soon = tokio::time::timeout(Duration::from_millis(1), asked).await;
        assert!(soon.is_err(), "it was answered at once");
        until(|| !b.sent("session/prompt").is_empty()).await;
        assert_eq!(all_stopped(b).await, 1);
    });
}

#[test]
fn a_judge_that_does_not_answer_in_time_is_ungraded() {
    let _flags = only_features(&["evals"]);
    bench(async |b| {
        let options = EvalJudgeOptions {
            timeout_ms: 1000,
            ..EvalJudgeOptions::default()
        };
        let graded = try_grade(judged(b, &[("ASK_SCRIPT", "hang")]), options).await.unwrap();
        assert_eq!(graded.verdict, EvalGradeVerdict::Ungraded);
        assert_eq!(graded.reason, "The judge did not answer within 1 seconds.");
    });
}

#[test]
fn an_agent_that_cannot_be_asked_is_ungraded_and_cost_nothing() {
    let _flags = only_features(&["evals"]);
    bench(async |b| {
        let cases = [
            (judged(b, &[("ASK_AUTH", "required")]), "not signed in"),
            (judged_with(b, &[], json!({ "hostId": "far" })), "cannot be asked"),
            (
                agent(json!({ "id": "grader", "driver": "claude-agent-sdk" })),
                "The judge's agent needs the claude-agent-sdk feature, which is off.",
            ),
        ];
        for (spec, reason) in cases {
            let graded = grade(spec).await;
            assert_eq!(graded.verdict, EvalGradeVerdict::Ungraded);
            assert!(graded.reason.contains(reason), "{}", graded.reason);
            assert_eq!(graded.judge.as_ref().unwrap().agent_id, "grader");
            assert_eq!(usage_of(graded), usage(0, &[], true), "{reason}");
        }
    });
}

#[test]
fn is_ungraded_when_nothing_answers_to_the_selector() {
    let _flags = only_features(&["evals"]);
    bench(async |_| {
        let logged = Lines::new();
        let none = || {
            Err(OrreryError::new(
                ErrorCode::AgentNotFound,
                "no agent fills role 'judge'",
            ))
        };
        let reply = put(&asking_with(none, logged.clone()), AbortSignal::never())
            .await
            .unwrap();
        let expected = EvalJudgeReply {
            agent_id: None,
            model: None,
            usage: usage(0, &[], true),
            answer: EvalJudgeAnswer::Failed("The configuration has no agent for this judge.".to_owned()),
        };
        assert_eq!(reply, expected);
        let [line] = &logged.all()[..] else {
            panic!("one line is logged");
        };
        assert_eq!(line.message, "an eval judge's agent was not found");
        assert_eq!(Value::Object(line.fields.clone()), json!({ "code": "AGENT_NOT_FOUND" }));
    });
}

#[test]
fn asks_nobody_while_the_flag_is_off() {
    let _flags = only_features(&[]);
    bench(async |b| {
        let refused = try_grade(judged(b, &[("ASK_SAY", &said("pass"))]), EvalJudgeOptions::default()).await;
        assert_eq!(*refused.unwrap_err().code(), ErrorCode::NotSupported);
        assert!(b.lines().is_empty());
    });
}
