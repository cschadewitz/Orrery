//! `packages/engine/test/request-submission-fixture.ts`: the submission service over the engine's own orchestrator
//! and configuration generations, for a workflow that starts and ends.

use std::rc::{Rc, Weak};

use orrery_admission::configuration_generation::{ConfigurationGenerations, GenerationAssets, GenerationOptions};
use orrery_admission::program::{RequestSubmissionOptions, RequestSubmissionService};
use orrery_base::{json, system_clock};
use orrery_contracts::agents::AgentRegistry;
use orrery_core::config::parse_orrery_config;
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::parse_workflow;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_plan::AdmissionStore;
use orrery_run::model::WorkflowRegistry;
use orrery_run::orchestrator::Orchestrator as _;
use orrery_store::Stores;

use crate::harness::NoAgents;

const PROGRAM: &str = r#"
id: program
name: Program
version: "1"
inputSchema:
  unknown: allow
  fields:
    request: { type: object }
    capturedGeneration: { type: string }
    token: { type: string, sensitive: true }
start: s
nodes:
  s: { type: start }
  e: { type: end }
edges: [{ from: s, to: e }]
"#;

pub struct Submissions {
    pub orchestrator: Rc<Orchestrator>,
    pub admissions: Rc<dyn AdmissionStore>,
    pub service: Rc<RequestSubmissionService>,
}

impl Submissions {
    pub async fn over(stores: Stores, admissions: Rc<dyn AdmissionStore>) -> Self {
        let definition = parse_workflow(PROGRAM, "<inline>").unwrap();
        let mut workflows = WorkflowRegistry::default();
        workflows.register(definition.clone());
        let orchestrator = Orchestrator::new(OrchestratorOptions::new(
            stores,
            Rc::new(AgentRegistry::new(system_clock())),
            Rc::new(workflows),
            Rc::new(TemplateRegistry::default()),
            Rc::new(NoAgents),
        ));
        let stores = orchestrator.stores().clone();
        let admission: Weak<Orchestrator> = Rc::downgrade(&orchestrator);
        let admission: Weak<dyn orrery_run::orchestrator::Orchestrator> = admission;
        let options = GenerationOptions {
            store: Rc::new(stores.execution.clone()),
            workflows: stores.workflows.clone(),
            load_assets: Rc::new(move |_| {
                let assets = GenerationAssets {
                    workflows: vec![definition.clone()],
                    ..GenerationAssets::default()
                };
                Box::pin(async move { Ok(assets) })
            }),
            admission: Rc::new(admission),
            validate_custom_node: None,
            node_types: None,
            restore_plugin_executors: None,
        };
        let config = json!({ "agents": [], "program": { "workflow": "program", "itemWorkflow": "program" } });
        let config = parse_orrery_config(&config).unwrap();
        let generations = ConfigurationGenerations::boot(options, &config, "fixture", None);
        let generations = Rc::new(generations.await.unwrap());
        orchestrator.generations.set(Some(generations.clone()));
        let service = RequestSubmissionService::new(RequestSubmissionOptions {
            stores,
            clock: system_clock(),
            admissions: admissions.clone(),
            launches: generations,
            retries: None,
        });
        Submissions {
            orchestrator,
            admissions,
            service: Rc::new(service.unwrap()),
        }
    }
}
