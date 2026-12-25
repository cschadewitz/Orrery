//! An orchestrator over stores in memory.

use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{Clock, FakeClock, Json, OrreryError, Result, json};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_core::template::TemplateRegistry;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_js::json::from_value;
use orrery_model::{OrreryEvent, RunCreated, RunStarted, StepScheduled, StepStarted, WorkflowDefinition, Workspace};
use orrery_run::model::{AgentRegistry, EventDraft, WorkflowRegistry};
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin};
use orrery_store::memory_stores;

/// Opens no session.
pub struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("this test opens no agent"))
    }
}

pub fn definition(value: Json) -> WorkflowDefinition {
    from_value(value).expect("a workflow definition")
}

/// `start` to `end`.
pub fn plain(id: &str, version: &str) -> WorkflowDefinition {
    definition(json!({
        "id": id,
        "name": id,
        "version": version,
        "vars": {},
        "inputs": {},
        "start": "start",
        "nodes": { "start": { "type": "start" }, "done": { "type": "end", "outcome": "success" } },
        "edges": [{ "from": "start", "to": "done" }],
    }))
}

pub struct Engine {
    pub orchestrator: Rc<Orchestrator>,
    pub clock: FakeClock,
}

impl Engine {
    pub fn new(workflows: impl IntoIterator<Item = WorkflowDefinition>) -> Self {
        Self::with(workflows, |_| {})
    }

    pub fn with(
        workflows: impl IntoIterator<Item = WorkflowDefinition>,
        change: impl FnOnce(&mut OrchestratorOptions),
    ) -> Self {
        let clock = FakeClock::new();
        let shared: Rc<dyn Clock> = Rc::new(clock.clone());
        let mut registry = WorkflowRegistry::default();
        for workflow in workflows {
            registry.register(workflow);
        }
        let mut options = OrchestratorOptions::new(
            memory_stores(Some(shared.clone())),
            Rc::new(AgentRegistry::new(shared.clone())),
            Rc::new(registry),
            Rc::new(TemplateRegistry::default()),
            Rc::new(NoAgents),
        );
        options.clock = Some(shared);
        change(&mut options);
        Engine {
            orchestrator: Orchestrator::new(options),
            clock,
        }
    }

    /// Write an event of a run as if some process had driven it.
    pub async fn record(&self, run_id: &str, event: impl Into<EventDraft>) -> OrreryEvent {
        let event = event.into().for_run(run_id);
        self.orchestrator.stores().events.append(event).await.unwrap()
    }

    /// The start of a run's log.
    pub async fn created(&self, run_id: &str, workflow_id: &str) {
        let workspace = Workspace::new("local".to_owned(), "/work".to_owned());
        let created = RunCreated::new(workflow_id.to_owned(), "1.0.0".to_owned(), workspace, IndexMap::new());
        self.record(run_id, created).await;
        self.record(run_id, RunStarted {}).await;
    }

    pub async fn step(&self, run_id: &str, step_run_id: &str, node_id: &str, node_type: &str) {
        let id = step_run_id.to_owned();
        let scheduled = StepScheduled::new(id.clone(), node_id.to_owned(), node_type.to_owned(), 1);
        self.record(run_id, scheduled).await;
        self.record(run_id, StepStarted::new(id)).await;
    }
}
