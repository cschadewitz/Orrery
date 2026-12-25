//! An orchestrator over the workflows and templates that Orrery ships, whose one agent is the scripted
//! agent, over a real ACP session. From packages/engine/test/helpers.ts.

use std::path::PathBuf;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_acp::open_acp_session;
use orrery_base::{Json, Result, json, system_clock};
use orrery_contracts::agents::{AgentRegistry, AgentSession, OpenSessionOptions};
use orrery_core::config::parse_orrery_config;
use orrery_core::template::{TemplateRegistry, load_templates};
use orrery_core::workflow::load_workflows;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_hosts::LocalHost;
use orrery_js::json::{parse, to_value};
use orrery_model::{OrreryEventType, RunState};
use orrery_run::model::WorkflowRegistry;
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin, StartRunOptions};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::memory_stores;
use orrery_testkit::{ScriptedAgent, ScriptedAgents, TempWorkspace, repository};

use crate::support::workflow;

/// `openAcpSession`.
pub struct Acp;

#[async_trait(?Send)]
impl SessionFactory for Acp {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        open_acp_session(options).await
    }
}

/// The workflows of the repository, as `orrery run` finds them by default.
pub fn shipped_workflows() -> WorkflowRegistry {
    let shipped = parse_orrery_config(&json!({})).unwrap();
    load_workflows(&shipped.workflows, repository().to_str().unwrap()).unwrap()
}

pub fn shipped_templates() -> TemplateRegistry {
    let shipped = parse_orrery_config(&json!({})).unwrap();
    load_templates(&shipped.templates, repository().to_str().unwrap()).unwrap()
}

/// The only workflow of the orchestrator is this one.
pub fn only_workflow(source: &str) -> impl FnOnce(&mut OrchestratorOptions) {
    let mut workflows = WorkflowRegistry::default();
    workflows.register(workflow(source));
    move |options| options.workflows = Rc::new(workflows)
}

pub struct Harness {
    pub orchestrator: Rc<Orchestrator>,
    pub workspace: TempWorkspace,
    prompt_log: PathBuf,
}

impl Harness {
    /// `playbook`: packages/testing/src/scripted-agent/playbook.ts.
    pub fn new(playbook: Json) -> Self {
        Self::with(ScriptedAgent::new(playbook), |_| {})
    }

    pub fn with(agent: ScriptedAgent, change: impl FnOnce(&mut OrchestratorOptions)) -> Self {
        let workspace = TempWorkspace::new();
        let prompt_log = workspace.join(".orrery-test/prompts.jsonl");
        let agent = ScriptedAgent {
            state_file: Some(workspace.join(".orrery-test/state.json")),
            prompt_log: Some(prompt_log.clone()),
            ..agent
        };
        let agents = AgentRegistry::new(system_clock());
        let here = LocalHost::new(orrery_model::LocalHost::new("local".to_owned()));
        agents.add_host(ScriptedAgents::on(here)).unwrap();
        agents.add_agent(agent.spec()).unwrap();
        let mut options = OrchestratorOptions::new(
            memory_stores(None),
            Rc::new(agents),
            Rc::new(shipped_workflows()),
            Rc::new(shipped_templates()),
            Rc::new(Acp),
        );
        options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new(workspace.path().to_string_lossy())));
        change(&mut options);
        Harness {
            orchestrator: Orchestrator::new(options),
            workspace,
            prompt_log,
        }
    }

    /// `startAndRun(options)`.
    pub async fn start_and_run(&self, options: StartRunOptions) -> RunState {
        let run_id = self.orchestrator.start_run(options, None).await.unwrap();
        self.orchestrator.run(&run_id).await.unwrap()
    }

    /// The payloads of a run's events of one type.
    pub async fn payloads(&self, run_id: &str, wanted: OrreryEventType) -> Vec<Json> {
        let events = self.orchestrator.stores().events.read(run_id).await.unwrap();
        let events = events.iter().filter(|event| event.event_type() == wanted);
        events.map(|event| to_value(event)["payload"].clone()).collect()
    }

    /// What the agent logged: each prompt it got, and each tool call it made.
    pub fn log(&self) -> Vec<Json> {
        let log = std::fs::read_to_string(&self.prompt_log).unwrap_or_default();
        log.lines().map(|line| parse(line).unwrap()).collect()
    }

    /// The text of each prompt the agent got.
    pub fn prompts(&self) -> Vec<String> {
        let log = self.log();
        let texts = log.iter().filter_map(|entry| entry["text"].as_str());
        texts.map(str::to_owned).collect()
    }
}
