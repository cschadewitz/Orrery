//! The engine, as a daemon with one agent has it.

use std::rc::Rc;

use orrery_contracts::agents::registry::AgentRegistry;
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::{WorkflowRegistry, parse_workflow};
use orrery_engine::orchestrator::OrchestratorOptions;
use orrery_model::AgentSpec;
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::{Stores, memory_stores};

use crate::place::{Place, local_host, sessions};

/// The options of an engine that runs this workflow with this agent, in a directory of its own.
pub fn engine(p: &Place, agent: AgentSpec, workflow: &str, templates: TemplateRegistry) -> OrchestratorOptions {
    let mut workflows = WorkflowRegistry::default();
    workflows.register(parse_workflow(workflow, "<inline>").unwrap());
    let agents = AgentRegistry::new(orrery_base::system_clock());
    agents.add_host(local_host()).unwrap();
    agents.add_agent(agent).unwrap();
    let runs = p.at("runs");
    std::fs::create_dir_all(&runs).unwrap();
    let stores: Stores = memory_stores(None);
    OrchestratorOptions {
        workspace_provider: Some(Rc::new(LocalWorkspaceProvider::new(runs))),
        ..OrchestratorOptions::new(
            stores,
            Rc::new(agents),
            Rc::new(workflows),
            Rc::new(templates),
            Rc::new(sessions(&p.at("orrery"))),
        )
    }
}
