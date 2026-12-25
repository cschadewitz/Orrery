//! A workflow's usage hold (#1179) through a run. A session reports its login's usage limits as it
//! opens (as Codex's rate-limit notification does), the agent keeps them, and the next agent step of
//! a workflow with `usageLimits.holdBelowPercentLeft` is held while a window has less left. The run
//! parks on the question. The step starts on the person's "start", or stops without a retry on
//! "stop". A window that has reset, or a workflow without the setting, holds nothing. From
//! packages/engine/test/usage-hold-1179.test.ts.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{FakeClock, Json, json};
use orrery_contracts::agents::{AgentRegistry, AgentUsageLimits, AgentUsageWindow};
use orrery_engine::executors::usage_hold::held_attempt_answer;
use orrery_engine::orchestrator::Orchestrator;
use orrery_js::json::from_value;
use orrery_model::{HumanInputRequest, HumanInputRequestKind, RunState, RunStatus, StepStatus};
use orrery_run::human_input::PausingHumanInput;
use orrery_run::orchestrator::{AnswerInput, Orchestrator as _, OrchestratorControl as _};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::delegation_id;
use crate::sessions::{Sessions, agents, assert_completed, end_turn, said, session};
use crate::support::{Engine, workflow};

/// 2026-12-03T10:00:00.000Z.
const NOW: i64 = 1_796_292_000_000;

const HOLD: &str = "usageLimits: { holdBelowPercentLeft: 20 }";

fn held(hold: &str, second: &str) -> String {
    format!(
        r#"
id: held
name: Held
{hold}
start: s
nodes:
  s: {{ type: start }}
  first:
    type: agent
    agent: {{ role: coder }}
    prompt: "first"
    completion: {{ maxAttempts: 3 }}
  second:
    type: agent
    agent: {{ role: coder }}
    {second}
    completion: {{ maxAttempts: 3 }}
  e: {{ type: end }}
edges: [{{ from: s, to: first }}, {{ from: first, to: second }}, {{ from: second, to: e }}]
"#
    )
}

fn limits(used_percent: f64) -> AgentUsageLimits {
    resetting(used_percent, "2026-12-03T12:00:00.000Z")
}

fn resetting(used_percent: f64, resets_at: &str) -> AgentUsageLimits {
    AgentUsageLimits {
        observed_at: "2026-12-03T10:00:00.000Z".to_owned(),
        plan: Some("pro".to_owned()),
        windows: vec![
            AgentUsageWindow {
                name: "5-hour window".to_owned(),
                used_percent,
                window_duration_mins: Some(300.0),
                resets_at: Some(resets_at.to_owned()),
            },
            AgentUsageWindow {
                name: "weekly window".to_owned(),
                used_percent: 30.0,
                window_duration_mins: Some(10_080.0),
                resets_at: None,
            },
        ],
    }
}

struct Setup {
    orchestrator: Rc<Orchestrator>,
    agents: Rc<AgentRegistry>,
    /// The first line of each prompt.
    prompts: Rc<RefCell<Vec<String>>>,
}

impl Setup {
    fn new(hold: &str, report: AgentUsageLimits) -> Self {
        Self::with(hold, report, "prompt: \"second\"")
    }

    fn with(hold: &str, report: AgentUsageLimits, second: &str) -> Self {
        let prompts = Rc::<RefCell<Vec<String>>>::default();
        let sent = prompts.clone();
        let sessions = Sessions::new(move |options, n| {
            // The login's limits, reported as the session opens.
            if let Some(reported) = &options.on_usage_limits {
                reported(Some(report.clone()));
            }
            let mut session = session(options, n);
            let sent = sent.clone();
            session.on_prompt = Some(Box::new(move |input, _| {
                let text = said(&input);
                sent.borrow_mut()
                    .push(text.split('\n').next().unwrap_or_default().to_owned());
                Box::pin(async { end_turn() })
            }));
            Ok(session)
        });
        let agents = agents(json!([{ "id": "codex", "command": "unused", "roles": ["coder"] }]));
        let engine = Engine::with([workflow(&held(hold, second))], |options| {
            options.agents = agents.clone();
            options.session_factory = sessions;
            options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new("/tmp")));
            options.clock = Some(Rc::new(FakeClock::at(NOW)));
            options.human_input = Some(Rc::new(PausingHumanInput));
        });
        Setup {
            orchestrator: engine.orchestrator,
            agents,
            prompts,
        }
    }

    async fn run(&self) -> RunState {
        let run_id = self
            .orchestrator
            .start_run(crate::support::starting("held", json!({})), None)
            .await
            .unwrap();
        self.orchestrator.run(&run_id).await.unwrap()
    }

    /// The questions of the run that nobody answered.
    async fn asked(&self, run_id: &str) -> Vec<HumanInputRequest> {
        let state = self.orchestrator.get_state(run_id).await.unwrap();
        state
            .human_inputs
            .into_values()
            .filter(|request| request.answer.is_none())
            .collect()
    }

    async fn answer(&self, run_id: &str, request: &HumanInputRequest, answer: &str) {
        let input = AnswerInput {
            request_id: request.id.clone(),
            answer: answer.to_owned(),
            run_id: Some(run_id.to_owned()),
            ..AnswerInput::default()
        };
        self.orchestrator.answer(input).await.unwrap();
    }
}

#[test]
fn keeps_the_limits_a_session_reports_as_the_agents() {
    local(async {
        let setup = Setup::new("", limits(42.0));
        setup.run().await;
        assert_eq!(setup.agents.health.get("codex").usage_limits, Some(limits(42.0)));
    });
}

#[test]
fn holds_the_next_step_while_a_window_is_below_the_threshold_and_starts_it_on_the_persons_say() {
    local(async {
        let setup = Setup::new(HOLD, limits(88.0));
        let run = setup.run().await.run;
        // The first step ran, as no limits were known yet. The second is held before its prompt.
        assert_eq!(run.status, RunStatus::Paused);
        assert_eq!(*setup.prompts.borrow(), ["first"]);
        let request = setup.asked(&run.id).await.remove(0);
        assert_includes(
            &request,
            json!({ "kind": "decision", "options": [{ "id": "start" }, { "id": "stop", "destructive": true }] }),
        );
        assert_eq!(
            request.question,
            "Agent codex's 5-hour window has 12% left, resetting at 2026-12-03T12:00:00.000Z. \
             This workflow holds a step while a window has less than 20% left. Start the step now?"
        );
        assert_includes(
            &request.context,
            json!({ "usageHold": { "agentId": "codex", "holdBelowPercentLeft": 20 } }),
        );
        setup.answer(&run.id, &request, "start").await;
        assert_completed(&setup.orchestrator.resume(&run.id).await.unwrap());
        assert_eq!(*setup.prompts.borrow(), ["first", "second"]);
    });
}

#[test]
fn stops_the_step_on_stop_with_no_retry() {
    local(async {
        let setup = Setup::new(HOLD, limits(95.0));
        let run = setup.run().await.run;
        let request = setup.asked(&run.id).await.remove(0);
        setup.answer(&run.id, &request, "stop").await;
        let resumed = setup.orchestrator.resume(&run.id).await.unwrap();
        assert_eq!(resumed.run.status, RunStatus::Failed);
        assert_eq!(*setup.prompts.borrow(), ["first"]);
        let mut attempts: Vec<_> = resumed.steps.values().filter(|step| step.node_id == "second").collect();
        assert_includes(
            attempts.last().unwrap(),
            json!({ "status": "failed", "error": { "code": "CANCELLED" } }),
        );
        // The stopped attempt is the last one: nothing retried it.
        attempts.retain(|step| step.status == StepStatus::Failed);
        assert_eq!(attempts.len(), 1);
    });
}

#[test]
fn keeps_a_persons_stop_when_the_window_has_reset_by_the_time_the_run_resumes() {
    local(async {
        let setup = Setup::new(HOLD, limits(95.0));
        let run = setup.run().await.run;
        let request = setup.asked(&run.id).await.remove(0);
        setup.answer(&run.id, &request, "stop").await;
        // The login has plenty left again before the run resumes. The person's stop still holds.
        setup.agents.health.record_usage_limits("codex", Some(limits(5.0)));
        let resumed = setup.orchestrator.resume(&run.id).await.unwrap();
        assert_eq!(resumed.run.status, RunStatus::Failed);
        assert_eq!(*setup.prompts.borrow(), ["first"]);
    });
}

#[test]
fn holds_a_code_review_step_too_before_its_session_opens() {
    local(async {
        let setup = Setup::with(HOLD, limits(90.0), "review: { target: uncommitted-changes }");
        let run = setup.run().await.run;
        assert_eq!(run.status, RunStatus::Paused);
        assert_eq!(*setup.prompts.borrow(), ["first"]);
        let pending = setup.asked(&run.id).await;
        assert_eq!(pending.len(), 1);
        assert!(pending[0].context.contains_key("usageHold"));
    });
}

fn holds_nothing(hold: &str, report: AgentUsageLimits) {
    local(async {
        let setup = Setup::new(hold, report);
        assert_completed(&setup.run().await);
        assert_eq!(*setup.prompts.borrow(), ["first", "second"]);
    });
}

#[test]
fn holds_nothing_when_the_windows_have_enough_left() {
    holds_nothing(HOLD, limits(70.0));
}

#[test]
fn holds_nothing_when_the_low_window_has_already_reset() {
    holds_nothing(HOLD, resetting(95.0, "2026-12-03T09:00:00.000Z"));
}

#[test]
fn holds_nothing_when_the_workflow_sets_no_hold() {
    holds_nothing("", limits(99.0));
}

/// Which recorded answer a held step's attempt takes (#1179).
mod recorded_answers {
    use pretty_assertions::assert_eq;

    use super::*;

    fn hold() -> Json {
        json!({ "usageHold": { "agentId": "codex", "holdBelowPercentLeft": 20 } })
    }

    type Order<'a> = &'a [(&'a str, &'a str, i64, StepStatus)];

    /// A run with these steps, and an answered question per step run, answer and context.
    fn answered(order: Order, answers: &[(&str, &str, Json)]) -> RunState {
        let steps = order
            .iter()
            .map(|(id, node, attempt, status)| delegation_id::step(id, node, *attempt, *status));
        let mut state = delegation_id::state(steps);
        for (n, (step_run_id, answer, context)) in answers.iter().enumerate() {
            let id = format!("h{n}");
            let mut request = HumanInputRequest::new(
                id.clone(),
                "run_1".to_owned(),
                (*step_run_id).to_owned(),
                HumanInputRequestKind::Decision,
                "Start the step now?".to_owned(),
                "2026-12-03T10:00:00.000Z".to_owned(),
            );
            request.answer = Some((*answer).to_owned());
            request.context = from_value(context.clone()).unwrap();
            state.human_inputs.insert(id, request);
        }
        state
    }

    fn taken(state: &RunState, current: &str, agent_id: &str, percent_left: f64) -> Option<String> {
        held_attempt_answer(state, &state.steps[current], agent_id, percent_left)
    }

    #[test]
    fn finds_this_nodes_previous_attempt_across_another_nodes_steps_in_between() {
        let state = answered(
            &[
                ("a1", "second", 1, StepStatus::Cancelled),
                ("b1", "other", 1, StepStatus::Cancelled),
                ("b2", "other", 2, StepStatus::Running),
                ("a2", "second", 2, StepStatus::Running),
            ],
            &[("b1", "start", hold()), ("a1", "stop", hold())],
        );
        assert_eq!(taken(&state, "a2", "codex", 20.0).as_deref(), Some("stop"));
        assert_eq!(taken(&state, "b2", "codex", 20.0).as_deref(), Some("start"));
    }

    #[test]
    fn takes_no_answer_of_another_hold_an_earlier_attempt_or_an_attempt_that_was_not_cancelled() {
        let at = |previous: StepStatus, attempts: [i64; 2], context: Json| {
            let order = [
                ("a1", "second", attempts[0], previous),
                ("a2", "second", attempts[1], StepStatus::Running),
            ];
            answered(&order, &[("a1", "start", context)])
        };
        let cancelled = at(StepStatus::Cancelled, [1, 2], hold());
        assert_eq!(taken(&cancelled, "a2", "codex", 20.0).as_deref(), Some("start"));
        // Another agent or threshold.
        assert_eq!(taken(&cancelled, "a2", "other", 20.0), None);
        assert_eq!(taken(&cancelled, "a2", "codex", 30.0), None);
        // Not the attempt right before (a later visit), or one that ran and failed.
        assert_eq!(
            taken(&at(StepStatus::Cancelled, [1, 1], hold()), "a2", "codex", 20.0),
            None
        );
        assert_eq!(
            taken(&at(StepStatus::Failed, [1, 2], hold()), "a2", "codex", 20.0),
            None
        );
        // A permission answer of that attempt is no answer to the hold.
        assert_eq!(
            taken(&at(StepStatus::Cancelled, [1, 2], json!({})), "a2", "codex", 20.0),
            None
        );
    }

    #[test]
    fn uses_a_start_at_most_once() {
        let state = answered(
            &[
                ("a1", "second", 1, StepStatus::Cancelled),
                ("a2", "second", 2, StepStatus::Cancelled),
                ("a3", "second", 3, StepStatus::Running),
            ],
            &[("a1", "start", hold())],
        );
        assert_eq!(taken(&state, "a2", "codex", 20.0).as_deref(), Some("start"));
        assert_eq!(taken(&state, "a3", "codex", 20.0), None);
    }
}
