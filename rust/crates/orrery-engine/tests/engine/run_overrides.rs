//! The selection overrides of a run (#186). `roles` sends an agent step to another agent than the
//! configuration maps, the child of a subworkflow inherits it, and replaying the log against a
//! registry whose configuration has changed since resolves the agents that the live run had. From
//! packages/engine/test/run-overrides.e2e.test.ts.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_acp::open_acp_session;
use orrery_base::{ErrorCode, Json, Result, json, system_clock};
use orrery_contracts::agents::{AgentRegistry, AgentSession, OpenSessionOptions};
use orrery_core::events::reduce_run;
use orrery_hosts::LocalHost;
use orrery_js::json::{from_value, to_value};
use orrery_model::{AgentSelector, RunOverrides};
use orrery_run::model::WorkflowRegistry;
use orrery_run::orchestrator::{
    Orchestrator as _, OrchestratorControl as _, SessionFactory, SessionOrigin, StartRunOptions,
};
use orrery_testkit::{ScriptedAgent, local};
use pretty_assertions::assert_eq;

use crate::harness::Harness;
use crate::sessions::assert_completed;
use crate::support::{starting, workflow};

const CHILD: &str = r#"
id: child
name: child
version: "1"
start: start
nodes:
  start: { type: start }
  build:
    type: agent
    agent: { role: builder }
    prompt: "child build"
    produces: [{ kind: note, path: ".orrery/child-note.md" }]
  done: { type: end, outcome: success }
edges:
  - { from: start, to: build }
  - { from: build, to: done }
"#;

const PARENT: &str = r#"
id: parent
name: parent
version: "1"
start: start
nodes:
  start: { type: start }
  build:
    type: agent
    agent: { role: builder }
    prompt: "parent build"
    produces: [{ kind: note, path: ".orrery/parent-note.md" }]
  sub: { type: subworkflow, workflow: child }
  done: { type: end, outcome: success }
edges:
  - { from: start, to: build }
  - { from: build, to: sub }
  - { from: sub, to: done }
"#;

fn playbook() -> Json {
    json!({ "kinds": { "note": [{ "data": { "status": "done" }, "body": "noted" }] } })
}

/// Opens real sessions, and notes whose they are.
#[derive(Default)]
struct Noting(RefCell<Vec<String>>);

#[async_trait(?Send)]
impl SessionFactory for Noting {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        self.0.borrow_mut().push(options.agent.id.clone());
        open_acp_session(options).await
    }
}

fn setup() -> (Harness, Rc<Noting>) {
    let opened = Rc::<Noting>::default();
    let harness = Harness::with(ScriptedAgent::new(playbook()), |options| {
        let mut workflows = WorkflowRegistry::default();
        workflows.register(workflow(CHILD));
        workflows.register(workflow(PARENT));
        options.workflows = Rc::new(workflows);
        options.session_factory = opened.clone();
    });
    // The harness registers the scripted agent as `scripted`. Add it as `claude` and `codex` too, and
    // map `builder` to the first, so that only an override can reach `codex`.
    let agents = &harness.orchestrator.agents;
    for id in ["claude", "codex"] {
        let agent = ScriptedAgent {
            id: Some(id.to_owned()),
            state_file: Some(harness.workspace.join(&format!(".orrery-test/{id}.json"))),
            ..ScriptedAgent::new(playbook())
        };
        agents.add_agent(agent.spec()).unwrap();
    }
    agents.map_role("builder".to_owned(), "claude".to_owned()).unwrap();
    (harness, opened)
}

fn builder(agent_id: &str) -> StartRunOptions {
    let overrides: RunOverrides = from_value(json!({ "roles": { "builder": agent_id } })).unwrap();
    StartRunOptions {
        overrides: Some(overrides),
        ..starting("parent", json!({}))
    }
}

/// The agent that `builder` means.
fn building(agents: &AgentRegistry) -> String {
    let selector: AgentSelector = from_value(json!({ "role": "builder" })).unwrap();
    agents.resolve(&selector).unwrap().agent.id.clone()
}

#[test]
fn sends_the_build_step_to_the_overriding_agent_in_the_run_and_in_its_subworkflow_child() {
    local(async {
        let (harness, opened) = setup();
        let state = harness.start_and_run(builder("codex")).await;
        assert_completed(&state);
        assert_eq!(
            to_value(&state.run.overrides),
            json!({ "roles": { "builder": "codex" } })
        );
        assert_eq!(*opened.0.borrow(), ["codex", "codex"]);

        let sub = state.steps.values().find(|step| step.node_id == "sub").unwrap();
        let child = harness.orchestrator.get_state(&sub.child_run_ids[0]).await.unwrap();
        assert_eq!(
            to_value(&child.run.overrides),
            json!({ "roles": { "builder": "codex" } })
        );

        // The shared registry is untouched: without the override `builder` is still `claude`.
        assert_eq!(building(&harness.orchestrator.agents), "claude");

        // Replay against a registry whose configuration has changed since resolves the same agents.
        let events = harness.orchestrator.stores().events.read(&state.run.id).await.unwrap();
        let replayed = reduce_run(&events).unwrap();
        let changed = AgentRegistry::new(system_clock());
        let here = LocalHost::new(orrery_model::LocalHost::new("local".to_owned()));
        changed.add_host(Rc::new(here)).unwrap();
        for id in ["claude", "codex", "gemini"] {
            let agent = ScriptedAgent {
                id: Some(id.to_owned()),
                ..ScriptedAgent::default()
            };
            changed.add_agent(agent.spec()).unwrap();
        }
        changed.map_role("builder".to_owned(), "gemini".to_owned()).unwrap();
        let changed = Rc::new(changed);
        assert_eq!(
            building(&changed.with_overrides(replayed.run.overrides.as_ref())),
            "codex"
        );
        assert_eq!(building(&changed), "gemini");
    });
}

#[test]
fn refuses_an_unknown_agent_before_the_run_is_created() {
    local(async {
        let (harness, _) = setup();
        let refused = harness.orchestrator.start_run(builder("nope"), None).await.unwrap_err();
        assert!(refused.is(ErrorCode::AgentNotFound), "{refused:?}");
        assert_eq!(refused.message(), "agent 'nope' not configured");
        assert_eq!(harness.orchestrator.list_runs().await.unwrap(), Vec::<String>::new());
    });
}

#[test]
fn an_unchanged_run_records_no_overrides() {
    local(async {
        let (harness, _) = setup();
        let started = harness
            .orchestrator
            .start_run(starting("parent", json!({})), None)
            .await;
        let state = harness.orchestrator.get_state(&started.unwrap()).await.unwrap();
        assert_eq!(state.run.overrides, None);
    });
}
