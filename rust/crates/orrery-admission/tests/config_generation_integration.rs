//! From packages/engine/test/config-generation-integration.test.ts: a run keeps the configuration it
//! was started under, in its children and after a restart under another one, and nothing of that
//! configuration's credentials reaches the public log or stands readable on disk.

#[path = "support/checkpoint.rs"]
mod checkpoint;

use std::cell::RefCell;
use std::fs;
use std::rc::Rc;

use checkpoint::{PlayCustom, Runs, object};
use orrery_admission::configuration_generation::{ConfigurationGenerations, GenerationAssets, GenerationOptions};
use orrery_admission::launch::{LaunchSelection, Launches};
use orrery_base::{ErrorCode, json};
use orrery_core::config::parse_orrery_config;
use orrery_core::events::pending_human_inputs;
use orrery_core::template::parse_prompt_template;
use orrery_core::workflow::parse_workflow;
use orrery_js::json::{from_value, stringify};
use orrery_model::{AgentSelector, AgentSelectorRole, OrreryConfig, OrreryEventInput, RunStatus, WorkflowDefinition};
use orrery_run::orchestrator::{Orchestrator, StartRunOptions};
use orrery_store::{Stores, file_stores, memory_stores};
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

const PARENT: &str = "
id: parent
name: Parent
version: '1'
inputSchema:
  fields:
    token: {type: string, sensitive: true}
start: start
nodes:
  start: {type: start}
  gate: {type: gate, question: Go?, options: [go]}
  child: {type: subworkflow, workflow: child}
  done: {type: end}
edges:
  - {from: start, to: gate}
  - {from: gate, to: child}
  - {from: child, to: done}
";
const CHILD: &str = "
id: child
name: Child
version: '1'
start: start
nodes:
  start: {type: start}
  trace: {type: custom:trace}
  done: {type: end}
edges:
  - {from: start, to: trace}
  - {from: trace, to: done}
";

fn workflows() -> Vec<WorkflowDefinition> {
    let parsed = [PARENT, CHILD].map(|text| parse_workflow(text, "<inline>").unwrap());
    parsed.into()
}

fn config(agent: &str) -> OrreryConfig {
    let config = json!({
        "agents": [
            {
                "id": "a",
                "command": "unused",
                "args": ["acp", "--api-key=arg-credential-canary"],
                "env": { "TOKEN": "credential-canary", "FORCE_COLOR": "1" },
                "mcpServers": [{ "name": "tools", "command": "unused", "args": ["mcp", "--token", "mcp-credential-canary"] }],
            },
            { "id": "b", "command": "unused" },
        ],
        "roles": { "builder": agent },
    });
    parse_orrery_config(&config).unwrap()
}

/// A daemon over these stores.
struct Daemon {
    runs: Rc<Runs>,
    generations: Rc<ConfigurationGenerations>,
    /// The agent and the template that each `custom:trace` node ran with.
    traces: Rc<RefCell<Vec<String>>>,
}

async fn make(stores: Stores, role: &str, body: &str) -> Daemon {
    let traces: Rc<RefCell<Vec<String>>> = Rc::default();
    let seen = traces.clone();
    let trace: PlayCustom = Rc::new(move |rc| {
        let generation = rc.generation.borrow().clone().expect("the run's configuration");
        let builder = AgentSelector::Role(AgentSelectorRole { role: "builder".into() });
        let agent = &generation.agents.resolve(&builder).unwrap().agent.id;
        let template = &generation.templates.get("prompt").unwrap().body;
        seen.borrow_mut().push(format!("{agent}:{template}"));
        let found = json!({
            "type": "vars.set",
            "runId": rc.id,
            "payload": { "vars": {
                "output": "credential-canary",
                "ordinary": "acp mcp 1",
                "configuredArgs": "arg-credential-canary mcp-credential-canary",
            } },
        });
        let found: OrreryEventInput = from_value(found).unwrap();
        Box::pin(async move { rc.emit(found.payload).await.map(|_| Ok(())) })
    });
    let runs = Runs::new(stores, workflows(), trace);
    let stores = runs.stores();
    let admission: Rc<dyn Orchestrator> = runs.clone();
    let template = parse_prompt_template(&format!("---\nid: prompt\n---\n{body}"), None).unwrap();
    let options = GenerationOptions {
        store: Rc::new(stores.execution.clone()),
        workflows: stores.workflows.clone(),
        load_assets: Rc::new(move |_| {
            let assets = GenerationAssets {
                workflows: workflows(),
                templates: vec![template.clone()],
                ..GenerationAssets::default()
            };
            Box::pin(async { Ok(assets) })
        }),
        admission: Rc::new(Rc::downgrade(&admission)),
        validate_custom_node: None,
        node_types: None,
        restore_plugin_executors: None,
    };
    let generations = ConfigurationGenerations::boot(options, &config(role), role, None).await;
    let generations = Rc::new(generations.unwrap());
    runs.generations.replace(Some(generations.clone()));
    Daemon {
        runs,
        generations,
        traces,
    }
}

async fn pinned_restart_retains_roles_and_templates_in_children(open: impl Fn() -> Stores) -> (Daemon, String) {
    let first = make(open(), "a", "old template").await;
    let captured = first.generations.capture_launch(LaunchSelection::workflow("parent"));
    let captured = captured.await.unwrap();
    let options = StartRunOptions {
        vars: Some(object(json!({ "token": "sensitive-input-canary" }))),
        ..StartRunOptions::default()
    };
    let run_id = captured.start_run(options).await.unwrap();
    let parked = first.runs.run(&run_id).await.unwrap();
    assert_eq!(parked.run.status, RunStatus::Paused);
    let asked = pending_human_inputs(&parked)[0];

    let second = make(open(), "b", "new template").await;
    let answered = json!({ "stepRunId": asked.step_run_id, "requestId": asked.id, "answer": "go" });
    second.runs.append(&run_id, "human.answered", answered).await;
    let result = second.runs.resume(&run_id).await.unwrap();
    assert_eq!(result.run.status, RunStatus::Completed);
    assert_eq!(*second.traces.borrow(), ["a:old template"]);
    let generation = captured.generation_id().to_owned();
    assert_eq!(result.run.provenance.unwrap().config_generation, generation);
    let events = stringify(&first.runs.events(&run_id).await);
    for canary in ["credential-canary", "sensitive-input-canary"] {
        assert!(!events.contains(canary), "{canary} in {events}");
    }
    (second, generation)
}

#[test]
fn memory_pinned_restart_retains_roles_and_templates_in_children_and_keeps_provenance_secret_free() {
    local(async {
        let stores = memory_stores(None);
        pinned_restart_retains_roles_and_templates_in_children(|| stores.clone()).await;
    });
}

#[test]
fn file_pinned_restart_retains_roles_and_templates_in_children_and_keeps_provenance_secret_free() {
    local(async {
        let dir = TempWorkspace::new();
        let path = dir.path().to_str().unwrap();
        let open = || file_stores(path, None, None).unwrap();
        let (second, generation) = pinned_restart_retains_roles_and_templates_in_children(open).await;

        let private = dir.join("private-execution");
        let snapshots: Vec<_> = dir
            .list("private-execution")
            .into_iter()
            .filter(|name| name.ends_with(".generation.json"))
            .collect();
        assert!(!snapshots.is_empty());
        for name in snapshots {
            let text = fs::read_to_string(private.join(&name)).unwrap();
            for canary in ["credential-canary", "old template"] {
                assert!(!text.contains(canary), "{canary} in {name}");
            }
        }
        fs::remove_file(private.join(format!("{generation}.generation.json"))).unwrap();
        let Err(lost) = second.generations.restore(&generation).await else {
            panic!("restored without its snapshot");
        };
        assert_eq!(*lost.code(), ErrorCode::RunState);
    });
}

#[test]
fn configured_literals_protect_public_history_even_without_sensitive_launch_inputs() {
    local(async {
        let daemon = make(memory_stores(None), "a", "old template").await;
        let launch = daemon.generations.capture_launch(LaunchSelection::workflow("child"));
        let id = launch
            .await
            .unwrap()
            .start_run(StartRunOptions::default())
            .await
            .unwrap();
        daemon.runs.run(&id).await.unwrap();
        let events = stringify(&daemon.runs.events(&id).await);
        assert!(!events.contains("credential-canary"), "{events}");
        let vars = daemon.runs.get_state(&id).await.unwrap().run.vars;
        assert_eq!(vars["output"], json!("[REDACTED]"));
        assert_eq!(vars["ordinary"], json!("acp mcp 1"));
        assert_eq!(vars["configuredArgs"], json!("[REDACTED] [REDACTED]"));
    });
}
