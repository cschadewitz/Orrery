//! Retry budget and run termination are node-type agnostic: custom node types get both. From
//! packages/engine/test/node-policy.test.ts.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use orrery_base::{Json, Result, json};
use orrery_core::workflow::{ValidationContext, validate_workflow};
use orrery_js::json::{from_value, to_value};
use orrery_model::recovery::needs_effect_review;
use orrery_model::{AgentTurnStarted, NodeDef, RunOutcome, RunState, RunStatus, StepResult, StepRun};
use orrery_run::orchestrator::Orchestrator as _;
use orrery_run::step::{StepContext, StepEffect, StepOutcome};
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::support::{Custom, Engine, completed, executors, workflow};

/// A field of a made-up node, or `null`.
fn field(ctx: &Rc<dyn StepContext>, name: &str) -> Json {
    match &**ctx.node() {
        NodeDef::Custom(node) => node.extra.get(name).cloned().unwrap_or_default(),
        node => panic!("{} is not made up", node.r#type()),
    }
}

/// The attempts each node has taken, by its id.
#[derive(Clone, Default)]
struct Attempts(Rc<RefCell<HashMap<String, i64>>>);

impl Attempts {
    fn next(&self, ctx: &Rc<dyn StepContext>) -> i64 {
        let mut attempts = self.0.borrow_mut();
        let count = attempts.entry(ctx.node_id().to_owned()).or_default();
        *count += 1;
        *count
    }

    fn of(&self, node_id: &str) -> i64 {
        self.0.borrow().get(node_id).copied().unwrap_or_default()
    }
}

/// Fails (retryably) until it has been attempted `succeedOn` times.
fn flaky(ctx: &Rc<dyn StepContext>, n: i64) -> StepOutcome {
    if n >= field(ctx, "succeedOn").as_i64().unwrap_or(1) {
        return completed();
    }
    let failed = StepOutcome::failed("FLAKY", format!("attempt {n} failed"))
        .with_details(json!({}))
        .retryable();
    match field(ctx, "mayAct") {
        Json::String(how) if how == "repeatable" => failed.with_effect(StepEffect::Repeatable),
        Json::Bool(true) => failed,
        // Unless told otherwise, it states that a failed attempt did nothing outside Orrery.
        _ => failed.with_effect(StepEffect::None),
    }
}

/// Stands in for the agent executor: attempt 1 fails before any prompt is sent, attempt 2 fails after
/// sending one (the agent may have acted), attempt 3 would succeed.
async fn agent(ctx: Rc<dyn StepContext>, n: i64) -> Result<StepOutcome> {
    let failed = |code, message| StepOutcome::failed(code, message).with_details(json!({})).retryable();
    if n == 1 {
        return Ok(failed("AGENT_SPAWN", "could not start the agent"));
    }
    if n >= 3 {
        return Ok(completed());
    }
    let [session, hash, preview] = ["sess", "h", "p"].map(str::to_owned);
    let sent = AgentTurnStarted::new(ctx.step_id().to_owned(), session, hash, preview, 0);
    ctx.emit(sent.into()).await?;
    Ok(failed("AGENT_FAILED", "lost the session"))
}

/// A plugin-provided terminal node: returning an outcome ends the run.
fn finish(ctx: &Rc<dyn StepContext>) -> StepOutcome {
    let outcome = match field(ctx, "outcome") {
        Json::Null => RunOutcome::Success,
        outcome => from_value(outcome).expect("an outcome"),
    };
    StepOutcome::completed(StepResult {
        outcome: Some(outcome),
        message: field(ctx, "message").as_str().map(str::to_owned),
        ..StepResult::default()
    })
}

struct Lab {
    engine: Engine,
    attempts: Attempts,
}

impl Lab {
    fn new(source: &str) -> Self {
        let attempts = Attempts::default();
        let (flakes, agents) = (attempts.clone(), attempts.clone());
        let custom = [
            Custom::new("custom:flaky", move |ctx| {
                let n = flakes.next(&ctx);
                async move { Ok(flaky(&ctx, n)) }
            }),
            Custom::new("agent", move |ctx| {
                let n = agents.next(&ctx);
                agent(ctx, n)
            }),
            Custom::new("custom:finish", |ctx| async move { Ok(finish(&ctx)) }),
        ];
        let engine = Engine::with([workflow(source)], |options| {
            options.executors = Some(executors(custom))
        });
        Lab { engine, attempts }
    }

    async fn run(&self, workflow_id: &str) -> RunState {
        self.engine.start_and_run(workflow_id, json!({})).await
    }

    /// The payloads of a run's events of one type.
    async fn payloads(&self, run_id: &str, event_type: &str) -> Vec<Json> {
        let events = self.engine.orchestrator.stores().events.read(run_id).await.unwrap();
        let events = events.iter().map(to_value).filter(|event| event["type"] == event_type);
        events.map(|event| event["payload"].clone()).collect()
    }
}

/// `custom:flaky` between a start and an end, with these fields.
fn flaky_flow(fields: &str) -> String {
    format!(
        r#"
id: flaky
name: flaky
start: s
nodes:
  s: {{ type: start }}
  work: {{ type: "custom:flaky", {fields} }}
  e: {{ type: end }}
edges: [{{ from: s, to: work }}, {{ from: work, to: e }}]
"#
    )
}

fn steps_of<'a>(state: &'a RunState, node_id: &str) -> Vec<&'a StepRun> {
    let steps = state.step_order.iter().map(|id| &state.steps[id]);
    steps.filter(|step| step.node_id == node_id).collect()
}

fn error_code(state: &RunState) -> &str {
    assert_eq!(state.run.status, RunStatus::Failed);
    &state.run.error.as_ref().unwrap().code
}

#[test]
fn retries_any_node_type_up_to_its_max_attempts() {
    local(async {
        let lab = Lab::new(&flaky_flow("succeedOn: 3, maxAttempts: 3"));
        let state = lab.run("flaky").await;
        assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
        let steps = state.step_order.iter().map(|id| &state.steps[id]);
        let steps = steps.map(|step| format!("{}:{}:{}", step.node_id, step.attempt, step.status));
        assert_eq!(
            Vec::from_iter(steps),
            [
                "s:1:completed",
                "work:1:failed",
                "work:2:failed",
                "work:3:completed",
                "e:1:completed"
            ]
        );
        assert_eq!(lab.attempts.of("work"), 3);
    });
}

#[test]
fn gives_up_once_the_budget_is_spent_and_defaults_to_a_single_attempt() {
    local(async {
        let lab = Lab::new(&flaky_flow("succeedOn: 4, maxAttempts: 2"));
        assert_eq!(error_code(&lab.run("flaky").await), "FLAKY");
        assert_eq!(lab.attempts.of("work"), 2);

        let lab = Lab::new(&flaky_flow("succeedOn: 2"));
        assert_eq!(lab.run("flaky").await.run.status, RunStatus::Failed);
        assert_eq!(lab.attempts.of("work"), 1);
    });
}

#[test]
fn never_repeats_an_attempt_that_may_have_acted_outside_orrery_whatever_its_budget() {
    // #357
    local(async {
        let lab = Lab::new(&flaky_flow("succeedOn: 2, maxAttempts: 3, mayAct: true"));
        let state = lab.run("flaky").await;
        assert_eq!(state.run.status, RunStatus::Failed);
        assert_eq!(lab.attempts.of("work"), 1);
        let failures = lab.payloads(&state.run.id, "step.failed").await;
        assert_eq!(failures[0]["willRetry"], false);
        assert_eq!(failures[0].get("effect"), None);
    });
}

#[test]
fn repeats_a_repeatable_attempt_within_its_budget_and_leaves_the_last_one_for_review() {
    // #357
    local(async {
        let lab = Lab::new(&flaky_flow("succeedOn: 5, maxAttempts: 2, mayAct: repeatable"));
        let state = lab.run("flaky").await;
        assert_eq!(state.run.status, RunStatus::Failed);
        assert_eq!(lab.attempts.of("work"), 2);
        let work = steps_of(&state, "work");
        assert_eq!(Vec::from_iter(work.iter().map(|step| step.no_effect)), [false, false]);
        assert!(needs_effect_review(work[1]));
        let failures = lab.payloads(&state.run.id, "step.failed").await;
        assert_eq!(failures.len(), 2);
        assert!(failures.iter().all(|payload| payload.get("effect").is_none()));
    });
}

#[test]
fn retries_an_agent_step_that_failed_before_sending_a_prompt_but_not_one_that_sent_it() {
    // #357
    local(async {
        let lab = Lab::new(
            "
id: agentic
name: agentic
start: s
nodes:
  s: { type: start }
  work: { type: agent, agent: coder, prompt: go, completion: { maxAttempts: 3 } }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
",
        );
        let state = lab.run("agentic").await;
        assert_eq!(error_code(&state), "AGENT_FAILED");
        assert_eq!(lab.attempts.of("work"), 2);
        let work = steps_of(&state, "work").into_iter();
        let work = work.map(|step| (step.attempt, step.dispatched));
        assert_eq!(Vec::from_iter(work), [(1, false), (2, true)]);
    });
}

#[test]
fn ends_the_run_on_any_step_that_returns_an_outcome_with_no_end_node_in_the_graph() {
    local(async {
        let source = r#"
id: terminal
name: terminal
start: s
nodes:
  s: { type: start }
  done: { type: "custom:finish", outcome: failure, message: "nothing to do" }
edges: [{ from: s, to: done }]
"#;
        let checked = validate_workflow(&workflow(source), &ValidationContext::default());
        assert_eq!(checked.errors, []);
        let lab = Lab::new(source);
        let state = lab.run("terminal").await;
        assert_eq!(state.run.status, RunStatus::Completed);
        assert_eq!(state.run.outcome, Some(RunOutcome::Failure));
        let ended = lab.payloads(&state.run.id, "run.completed").await;
        assert_includes(&ended, json!([{ "outcome": "failure", "message": "nothing to do" }]));
    });
}
