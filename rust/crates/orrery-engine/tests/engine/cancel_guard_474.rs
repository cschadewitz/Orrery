//! A keyed cancel's guard (#474): its check runs at the mutation boundary and its operation id is
//! recorded on the named run's `run.cancelled`, whether the run is driven here (carried by the live
//! context to the event its interpreter writes) or parked (appended under the lease). From
//! packages/engine/test/cancel-guard-474.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, Promise, Result, json, system_clock};
use orrery_contracts::agents::{AgentRegistry, AgentRegistryConfig, AgentSession, OpenSessionOptions};
use orrery_model::config::parse_orrery_config;
use orrery_model::{OrreryEventPayload, RunCancelled, RunStatus};
use orrery_run::human_input::PausingHumanInput;
use orrery_run::orchestrator::{CancelGuard, Orchestrator as _};
use orrery_testkit::{FakeSession, local};
use pretty_assertions::assert_eq;

use crate::agents::{Machine, Opening};
use crate::recovery::{driving, in_time};
use crate::support::{Engine, workflow};

const WORKFLOW: &str = r#"
id: turn
name: Turn
start: s
nodes:
  s: { type: start }
  work: { type: agent, agent: { role: coder }, prompt: "go" }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
"#;

const ASKING: &str = r#"
id: asking
name: Asking
start: s
nodes:
  s: { type: start }
  gate: { type: decision, source: { kind: human, question: "Which?" }, options: [a, b] }
  e: { type: end }
edges: [{ from: s, to: gate }, { from: gate, to: e }]
"#;

const PARENT: &str = r#"
id: parent
name: Parent
start: s
nodes:
  s: { type: start }
  child: { type: subworkflow, workflow: asking }
  e: { type: end }
edges: [{ from: s, to: child }, { from: child, to: e }]
"#;

struct App {
    engine: Engine,
    /// The agent's turn has begun.
    running: Promise<()>,
}

impl App {
    fn new() -> Self {
        let (running, started) = Promise::with_resolver();
        let open = move |options: OpenSessionOptions| -> Rc<dyn AgentSession> {
            let started = started.clone();
            let mut session = FakeSession::new("sess_1", &options.agent.id);
            session.cwd = options.cwd;
            // A turn that runs until it is cancelled.
            session.on_prompt = Some(Box::new(move |_, options| {
                started.resolve(());
                Box::pin(async move {
                    options.signal.expect("a signal").wait().await;
                    Err(OrreryError::new(ErrorCode::Cancelled, "stopped"))
                })
            }));
            Rc::new(session)
        };
        let config = json!({ "agents": [{ "id": "codex", "command": "unused", "roles": ["coder"] }] });
        let config = parse_orrery_config(&config).unwrap();
        let config = AgentRegistryConfig {
            hosts: config.hosts,
            agents: config.agents,
            roles: config.roles,
            ..AgentRegistryConfig::default()
        };
        let agents = AgentRegistry::from_config(config, system_clock(), None, |host| Rc::new(Machine(host)));
        let engine = Engine::with([WORKFLOW, ASKING, PARENT].map(workflow), |options| {
            options.agents = Rc::new(agents.unwrap());
            options.human_input = Some(Rc::new(PausingHumanInput));
            options.session_factory = Rc::new(Opening(open));
        });
        App { engine, running }
    }

    async fn cancel(&self, run_id: &str, reason: &str, guard: Option<CancelGuard>) -> Result<()> {
        let orchestrator = &self.engine.orchestrator;
        orchestrator.cancel(run_id, Some(reason.to_owned()), None, guard).await
    }

    async fn cancelled(&self, run_id: &str) -> Vec<RunCancelled> {
        let events = self.engine.orchestrator.stores().events.read(run_id).await.unwrap();
        let cancelled = events.into_iter().filter_map(|event| match event.payload {
            OrreryEventPayload::RunCancelled(cancelled) => Some(cancelled),
            _ => None,
        });
        cancelled.collect()
    }
}

fn guard(command_id: &str, check: impl Fn() -> Result<()> + 'static) -> Option<CancelGuard> {
    Some(CancelGuard {
        command_id: Some(command_id.to_owned()),
        before_cancel: Some(Rc::new(move || {
            let checked = check();
            Box::pin(async { checked })
        })),
    })
}

#[test]
fn checks_before_a_live_runs_abort_and_records_its_operation_id_on_the_interpreters_run_cancelled() {
    local(async {
        let app = App::new();
        let run_id = app.engine.open("turn").await;
        let done = driving(&app.engine.orchestrator, &run_id);
        in_time(app.running.clone()).await;
        let checks = Rc::new(RefCell::new(Vec::new()));
        let check = |name: &'static str| {
            let checks = checks.clone();
            move || {
                checks.borrow_mut().push(name);
                Ok(())
            }
        };
        let first = guard("op_synthetic", check("checked"));
        app.cancel(&run_id, "operator", first).await.unwrap();
        // A second cancel of the same live run is a no-op: it neither checks nor takes the marker.
        let second = guard("op_other", check("again"));
        app.cancel(&run_id, "again", second).await.unwrap();
        assert_eq!(in_time(done).await.unwrap().run.status, RunStatus::Cancelled);
        assert_eq!(*checks.borrow(), ["checked"]);
        let cancelled = app.cancelled(&run_id).await;
        assert_eq!(cancelled.len(), 1);
        assert_eq!(cancelled[0].command_id.as_deref(), Some("op_synthetic"));
    });
}

#[test]
fn refuses_a_live_runs_cancel_whose_check_fails_with_no_abort() {
    local(async {
        let app = App::new();
        let run_id = app.engine.open("turn").await;
        let done = driving(&app.engine.orchestrator, &run_id);
        in_time(app.running.clone()).await;
        let revoked = guard("op_revoked", || Err(OrreryError::new(ErrorCode::RunState, "revoked")));
        let refused = app.cancel(&run_id, "operator", revoked).await.unwrap_err();
        assert_eq!((refused.code(), refused.message()), (&ErrorCode::RunState, "revoked"));
        assert_eq!(app.cancelled(&run_id).await, []);
        app.cancel(&run_id, "operator", None).await.unwrap();
        assert_eq!(in_time(done).await.unwrap().run.status, RunStatus::Cancelled);
        assert_eq!(app.cancelled(&run_id).await[0].command_id, None);
    });
}

#[test]
fn checks_before_each_run_of_a_parked_tree_children_first_and_a_refusal_cancels_none_of_them() {
    local(async {
        let app = App::new();
        let orchestrator = &app.engine.orchestrator;
        let parent = app.engine.start_and_run("parent", json!({})).await;
        assert_eq!(parent.run.status, RunStatus::Paused);
        let children: Vec<_> = parent.steps.values().flat_map(|step| &step.child_run_ids).collect();
        let (parent, child) = (&parent.run.id, children[0]);
        let revoked = guard("op_revoked", || Err(OrreryError::new(ErrorCode::RunState, "revoked")));
        let refused = app.cancel(parent, "operator", revoked).await.unwrap_err();
        assert_eq!(refused.message(), "revoked");
        for run_id in [parent, child] {
            assert_eq!(app.cancelled(run_id).await, []);
            let state = orchestrator.get_state(run_id).await.unwrap();
            assert_eq!(state.run.status, RunStatus::Paused);
        }

        let checks = Rc::new(Cell::new(0));
        let counted = checks.clone();
        let counting = guard("op_tree", move || {
            counted.set(counted.get() + 1);
            Ok(())
        });
        app.cancel(parent, "operator", counting).await.unwrap();
        assert_eq!(checks.get(), 2);
        assert_eq!(app.cancelled(parent).await[0].command_id.as_deref(), Some("op_tree"));
        // The marker is the named run's alone.
        assert_eq!(app.cancelled(child).await[0].command_id, None);
    });
}
