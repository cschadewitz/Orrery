//! An orchestrator that opens its sessions as the daemon does, and the scripted agent as a process.

use std::cell::RefCell;
use std::path::Path;
use std::process::Command;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{Json, silent_logger, system_clock};
use orrery_contracts::agents::registry::{AgentRegistry, AgentRegistryConfig};
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::parse_workflow;
use orrery_daemon::config_file::{LoadedConfig, parse_config};
use orrery_daemon::session_factory::{OrrerySessions, SessionLayout, StandingGrants};
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_guards::capability_use::CapabilityUse;
use orrery_js::json::{parse, stringify, to_value};
use orrery_model::{OrreryEvent, RunState};
use orrery_run::model::WorkflowRegistry;
use orrery_run::orchestrator::{Orchestrator as _, StartRunOptions};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::memory_stores;
use orrery_testkit::{ScriptedAgent, TempWorkspace, local, repository};

/// Runs a test for at most a minute.
pub fn within_a_minute(test: impl Future<Output = ()>) {
    let limited = async { tokio::time::timeout(Duration::from_secs(60), test).await };
    local(limited).expect("the test took too long");
}

pub fn text(path: &Path) -> String {
    path.to_str().expect("a path in UTF-8").to_owned()
}

/// `scriptedAgentSpec(options)`: the repository's scripted agent, from its sources. Its command is a path, as
/// the `PATH` of an SSH host is that host's own.
pub fn scripted_agent(agent: &ScriptedAgent) -> Json {
    let node = Command::new("node").args(["-p", "process.execPath"]).output();
    let node = String::from_utf8(node.expect("Node").stdout).expect("a path in UTF-8");
    let at = |path: &str| text(&repository().join(path));
    let program = [
        at("node_modules/tsx/dist/cli.mjs"),
        "--tsconfig".to_owned(),
        at("tsconfig.json"),
        at("packages/testing/src/scripted-agent/main.ts"),
    ];
    let mut spec = agent.spec();
    spec.command = node.trim_end().to_owned();
    spec.args.splice(..0, program);
    to_value(&spec)
}

/// What the agent appended to one of its logs; nothing when it never got that far.
pub fn logged(log: &Path) -> Vec<Json> {
    let lines = std::fs::read_to_string(log).unwrap_or_default();
    lines.lines().map(|line| parse(line).expect("JSON")).collect()
}

pub struct Engine {
    pub orchestrator: Rc<Orchestrator>,
    /// The capability uses it asked about, each time. Every one is granted.
    pub asked: Rc<RefCell<Vec<Vec<CapabilityUse>>>>,
}

impl Engine {
    /// One whose runs work in `dir`, with this configuration and workflow.
    pub fn new(dir: &TempWorkspace, config: &Json, workflow: &str) -> Self {
        let loaded = LoadedConfig {
            config: parse_config(config).expect("a configuration"),
            config_dir: text(dir.path()),
            config_file: None,
        };
        let config = loaded.config.clone();
        let config = AgentRegistryConfig {
            hosts: config.hosts,
            agents: config.agents,
            roles: config.roles,
            capabilities: config.capabilities,
            secrets: config.secrets,
        };
        let agents = AgentRegistry::from_config(config, system_clock(), None, orrery_hosts::create_host);
        let agents = Rc::new(agents.expect("agents"));
        let sessions = OrrerySessions::new(SessionLayout::of(&loaded), "0.0.0", silent_logger(), None);
        let sessions = StandingGrants {
            agents: agents.clone(),
            sessions: Rc::new(sessions),
        };
        let mut workflows = WorkflowRegistry::default();
        workflows.register(parse_workflow(workflow, "workflow").expect("a workflow"));
        let asked: Rc<RefCell<Vec<_>>> = Rc::default();
        let asking = asked.clone();
        let orchestrator = Orchestrator::new(OrchestratorOptions {
            workspace_provider: Some(Rc::new(LocalWorkspaceProvider::new(text(dir.path())))),
            capability_use: Some(Rc::new(move |_, uses| {
                asking.borrow_mut().push(uses);
                Box::pin(async { Ok(()) })
            })),
            ..OrchestratorOptions::new(
                memory_stores(None),
                agents,
                Rc::new(workflows),
                Rc::new(TemplateRegistry::default()),
                Rc::new(sessions),
            )
        });
        Engine { orchestrator, asked }
    }

    /// `startAndRun({ workflowId: "flow" })`, and the run's events.
    pub async fn run(&self) -> (RunState, Vec<OrreryEvent>) {
        let options = StartRunOptions {
            workflow_id: Some("flow".to_owned()),
            ..StartRunOptions::default()
        };
        let run_id = self.orchestrator.start_run(options, None).await.expect("a run");
        let state = self.orchestrator.run(&run_id).await.expect("its end");
        let events = self.orchestrator.stores().events.read(&run_id).await;
        (state, events.expect("its events"))
    }
}

/// `expect(JSON.stringify(events)).toMatch(…)`.
#[track_caller]
pub fn assert_said(events: &[OrreryEvent], message: &str) {
    let events = stringify(&to_value(events));
    assert!(events.contains(message), "{events}");
}
