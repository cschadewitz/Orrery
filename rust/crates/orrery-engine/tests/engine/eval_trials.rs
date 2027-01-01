//! Eval trial runs (#2465, incubating flag `evals`): who may mark one, that every run of its tree and every
//! restart keeps the mark, what it asks and whom, and that a run without the mark is as it was. From
//! packages/engine/test/eval-trials-2465.test.ts.
//!
//! Elsewhere: memory_runs.rs has its cases of project memory in a trial, and orrery-memory's tests "refuses
//! the memory consolidation nodes before they read anything".

use std::cell::Cell;
use std::rc::Rc;

use orrery_admission::launch::{LaunchSelection, Launches as _};
use orrery_base::{ErrorCode, OrreryError, json, system_clock};
use orrery_contracts::agents::{AgentRegistry, AgentSpec};
use orrery_core::events::{reduce_run, reduce_run_summary, run_summary};
use orrery_core::features::only_features;
use orrery_hosts::LocalHost;
use orrery_js::json::{from_value, to_value};
use orrery_model::{EffectReviewDecision, EvalTrial, RunState, RunStatus};
use orrery_run::human_input::{PausingHumanInput, auto_human_input};
use orrery_run::orchestrator::{
    AnswerInput, CheckpointAttemptOptions, Orchestrator as _, OrchestratorControl as _, ReviewOptions, StartRunOptions,
};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_schema::Parse as _;
use orrery_store::{Stores, memory_stores};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::admission_execution_fixture::{WORKFLOW, actor, admission_runtime};
use crate::harness::Harness;
use crate::sdlc::sdlc;
use crate::sessions::Sessions;
use crate::support::{Engine, starting, step, workflow};

const PARENT: &str = r#"
id: parent
name: Parent
version: "1"
start: s
nodes:
  s: { type: start }
  sub: { type: subworkflow, workflow: child }
  done: { type: end }
edges:
  - { from: s, to: sub }
  - { from: sub, to: done }
"#;
const CHILD: &str = r#"
id: child
name: Child
version: "1"
start: s
nodes:
  s: { type: start }
  gate: { type: gate, question: "Go on?", options: [yes, no] }
  done: { type: end }
edges:
  - { from: s, to: gate }
  - { from: gate, to: done }
"#;
const DELEGATES: &str = r#"
id: delegates
name: Delegates
version: "1"
start: s
nodes:
  s: { type: start }
  away: { type: agent, agent: { id: away }, prompt: "Do it." }
  done: { type: end }
edges:
  - { from: s, to: away }
  - { from: away, to: done }
"#;

pub fn trial() -> EvalTrial {
    EvalTrial {
        experiment_id: "exp_1".to_owned(),
        trial_id: "trial_1".to_owned(),
        case_id: "null-check".to_owned(),
        variant_id: "baseline".to_owned(),
        repeat: 2,
    }
}

/// `startRun({ workflowId, evalTrial })`.
fn of_trial(workflow_id: &str) -> StartRunOptions {
    StartRunOptions {
        eval_trial: Some(trial()),
        ..starting(workflow_id, json!({}))
    }
}

fn gated(stores: Stores) -> Engine {
    Engine::with([workflow(PARENT), workflow(CHILD)], |options| {
        options.stores = stores;
        options.human_input = Some(Rc::new(PausingHumanInput));
        options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new("/tmp")));
    })
}

async fn start_and_run(engine: &Engine, options: StartRunOptions) -> RunState {
    let run_id = engine.orchestrator.start_run(options, None).await.unwrap();
    engine.orchestrator.run(&run_id).await.unwrap()
}

#[test]
fn records_the_mark_on_the_root_and_its_children_and_keeps_it_over_a_restart_and_a_resume() {
    local(async {
        let stores = memory_stores(None);
        let on = only_features(&["evals"]);
        let parked = start_and_run(&gated(stores.clone()), of_trial("parent")).await;
        assert_eq!(parked.run.status, RunStatus::Paused);
        assert_eq!(parked.run.eval_trial, Some(trial()));
        drop(on);

        // Another process over the same store, where the flag may be off by now.
        let _off = only_features(&[]);
        let next = gated(stores).orchestrator;
        let [ask] = next.pending_inputs(None, None).await.unwrap().try_into().unwrap();
        let answer = AnswerInput {
            request_id: ask.id,
            answer: "yes".to_owned(),
            ..AnswerInput::default()
        };
        next.answer(answer).await.unwrap();
        let done = next.resume(&parked.run.id).await.unwrap();
        assert_eq!(done.run.status, RunStatus::Completed);
        assert_eq!(done.run.eval_trial, Some(trial()));

        let runs = next.list_run_summaries().await.unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs.iter().filter(|run| run.parent_run_id.is_some()).count(), 1);
        for run in runs {
            assert_eq!(run.eval_trial, Some(trial()));
            let state = next.get_state(&run.id).await.unwrap();
            assert_eq!(run_summary(&state).eval_trial, Some(trial()));
        }
    });
}

#[test]
fn refuses_one_with_the_flag_off_malformed_or_bound_to_a_request_a_work_item_or_a_parent() {
    local(async {
        let on = only_features(&["evals"]);
        let engine = gated(memory_stores(None));
        let orchestrator = &engine.orchestrator;
        let plain = engine.open("parent").await;
        let refused = async |options| orchestrator.start_run(options, None).await.unwrap_err();
        let child = StartRunOptions {
            parent_run_id: Some(plain.clone()),
            ..of_trial("parent")
        };
        assert_eq!(*refused(child).await.code(), ErrorCode::RunState);
        let malformed = StartRunOptions {
            eval_trial: Some(EvalTrial { repeat: 0, ..trial() }),
            ..of_trial("parent")
        };
        assert_eq!(*refused(malformed).await.code(), ErrorCode::RunState);
        let at = "2026-03-01T09:00:00.000Z";
        let request = json!({
            "id": "req_1", "title": "A request", "body": "", "source": { "kind": "manual" },
            "status": "new", "labels": [], "createdAt": at, "updatedAt": at,
        });
        let request = from_value(request).unwrap();
        orchestrator.stores().requests.put(request).await.unwrap();
        let bound = StartRunOptions {
            request_id: Some("req_1".to_owned()),
            ..of_trial("parent")
        };
        assert_eq!(*refused(bound).await.code(), ErrorCode::NotSupported);
        drop(on);
        let _off = only_features(&[]);
        let dark = refused(of_trial("parent")).await;
        assert_eq!(
            dark.message(),
            "eval trials need the incubating 'evals' flag: set ORRERY_INCUBATING=evals"
        );
        assert_eq!(orchestrator.stores().events.list_runs().await.unwrap(), [plain]);
    });
}

#[test]
fn leaves_a_run_without_the_mark_exactly_as_it_was() {
    local(async {
        let _on = only_features(&["evals"]);
        let engine = gated(memory_stores(None));
        let state = engine.start_and_run("parent", json!({})).await;
        let events = engine.orchestrator.stores().events.read(&state.run.id).await.unwrap();
        assert!(to_value(&events[0])["payload"].get("evalTrial").is_none());
        assert!(to_value(&reduce_run(&events).unwrap().run).get("evalTrial").is_none());
        let summary = to_value(&reduce_run_summary(&events).unwrap());
        assert!(summary.get("evalTrial").is_none());
    });
}

#[test]
fn does_not_hand_a_step_to_another_daemon_which_could_not_tell_it_is_a_trial() {
    local(async {
        let _on = only_features(&["evals"]);
        let opened = Rc::new(Cell::new(0));
        let counted = opened.clone();
        let sessions = Sessions::new(move |_, _| {
            counted.set(counted.get() + 1);
            Err(OrreryError::new(ErrorCode::AgentTransport, "reached the other daemon"))
        });
        let away = json!({
            "id": "away", "type": "orrery-daemon", "profile": "box-a", "command": "", "workflow": "task",
        });
        let agents = AgentRegistry::new(system_clock());
        let machine = LocalHost::new(orrery_model::LocalHost::new("local".to_owned()));
        agents.add_host(Rc::new(machine)).unwrap();
        agents.add_agent(AgentSpec::parse(&away).unwrap()).unwrap();
        let engine = Engine::with([workflow(DELEGATES)], |options| {
            options.agents = Rc::new(agents);
            options.session_factory = sessions;
        });
        let trial = start_and_run(&engine, of_trial("delegates")).await;
        assert_eq!(trial.run.status, RunStatus::Failed);
        let error = step(&trial, "away").error.clone().unwrap();
        assert_eq!(
            to_value(&error),
            json!({
                "code": "NOT_SUPPORTED",
                "message": "step 'away' delegates to another daemon, which an eval trial cannot do",
                "details": { "nodeId": "away", "agentId": "away" },
            })
        );
        assert_eq!(opened.get(), 0);

        // The same step of an ordinary run is sent.
        engine.start_and_run("delegates", json!({})).await;
        assert!(opened.get() > 0);
    });
}

#[test]
fn passes_through_a_captured_launch_with_a_reserved_run_id() {
    local(async {
        let _on = only_features(&["evals"]);
        let fixture = admission_runtime(memory_stores(None), || Box::pin(async {})).await;
        let started = async |admission: Option<&str>, eval_trial, run_id: &str| {
            let launch = fixture.generations.capture_launch(LaunchSelection::workflow(WORKFLOW));
            let options = StartRunOptions {
                actor: Some(actor()),
                admission_run_id: Some(run_id.to_owned()),
                direct_admission_id: admission.map(str::to_owned),
                eval_trial,
                ..StartRunOptions::default()
            };
            launch.await.unwrap().start_run(options).await
        };
        let first = "run_0f6d5a1e-5c6b-4f3e-9a59-0d7c2b1a4e01";
        let admission = Some("admission_0f6d5a1e-5c6b-4f3e-9a59-0d7c2b1a4e02");
        assert_eq!(started(admission, Some(trial()), first).await.unwrap(), first);
        let summary = fixture.engine.orchestrator.get_summary(first).await.unwrap();
        assert_eq!(summary.eval_trial, Some(trial()));

        // A trial's own reservation is in its experiment's journal, and is no admission (#2471).
        let second = "run_0f6d5a1e-5c6b-4f3e-9a59-0d7c2b1a4e03";
        assert_eq!(started(None, Some(trial()), second).await.unwrap(), second);
        let third = "run_0f6d5a1e-5c6b-4f3e-9a59-0d7c2b1a4e04";
        let refused = started(None, None, third).await.unwrap_err();
        assert_eq!(refused.message(), "Invalid reserved admission identity");
    });
}

#[test]
fn keeps_the_mark_on_a_checkpoint_attempt_of_a_failed_trial() {
    local(async {
        let _on = only_features(&["evals"]);
        let h = Harness::new(json!({ "kinds": {
            "spec": [{
                "data": { "status": "ready", "risk": "low" },
                "body": "# Spec\n\nEnough words to satisfy the minimum body length requirement of the design step.",
            }],
            "implementation": [{ "skip": true }],
        } }));
        let options = StartRunOptions {
            eval_trial: Some(trial()),
            ..sdlc()
        };
        let failed = h.start_and_run(options).await;
        assert_eq!(failed.run.status, RunStatus::Failed);
        let o = &h.orchestrator;
        let (build, again) = (step(&failed, "build"), EffectReviewDecision::RunAgain);
        let reviewed = o.review_effect(&failed.run.id, &build.id, again, ReviewOptions::default());
        reviewed.await.unwrap();
        let attempt = CheckpointAttemptOptions {
            run_id: failed.run.id.clone(),
            ..CheckpointAttemptOptions::default()
        };
        let attempt = o.start_checkpoint_attempt(attempt).await.unwrap();
        assert_eq!(o.get_summary(&attempt).await.unwrap().eval_trial, Some(trial()));
    });
}

/// `ownHumanInput`: nobody is asked for a trial, whoever answers for the other runs.
#[test]
fn parks_at_a_question_that_an_ordinary_run_is_given_an_answer_to() {
    local(async {
        let _on = only_features(&["evals"]);
        let engine = Engine::with([workflow(PARENT), workflow(CHILD)], |options| {
            options.human_input = Some(auto_human_input(None));
        });
        let ordinary = engine.start_and_run("parent", json!({})).await;
        assert_eq!(ordinary.run.status, RunStatus::Completed);
        let trial = start_and_run(&engine, of_trial("parent")).await;
        assert_eq!(trial.run.status, RunStatus::Paused);
    });
}
