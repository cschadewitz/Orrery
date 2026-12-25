//! An orchestrator over stores in memory.

use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{Clock, FakeClock, Json, LocalBoxFuture, OrreryError, Result, json};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::parse_workflow;
use orrery_engine::executors::builtin_executors;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_js::json::from_value;
use orrery_model::{
    OrreryEvent, RunCreated, RunStarted, RunState, StepRun, StepScheduled, StepStarted, WorkflowDefinition, Workspace,
};
use orrery_run::model::{AgentRegistry, EventDraft, WorkflowRegistry};
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin, StartRunOptions};
use orrery_run::step::{NodeExecutor, NodeExecutorRegistry, StepContext, StepOutcome};
use orrery_store::memory_stores;

/// Opens no session.
pub struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("this test opens no agent"))
    }
}

type Execute = Box<dyn Fn(Rc<dyn StepContext>) -> LocalBoxFuture<'static, Result<StepOutcome>>>;

/// A node type that a test makes up.
pub struct Custom {
    node_type: &'static str,
    execute: Execute,
}

impl Custom {
    pub fn new<F>(node_type: &'static str, execute: impl Fn(Rc<dyn StepContext>) -> F + 'static) -> Rc<Self>
    where
        F: Future<Output = Result<StepOutcome>> + 'static,
    {
        let execute: Execute = Box::new(move |ctx| Box::pin(execute(ctx)));
        Rc::new(Custom { node_type, execute })
    }
}

#[async_trait(?Send)]
impl NodeExecutor for Custom {
    fn node_type(&self) -> &str {
        self.node_type
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        (self.execute)(ctx).await
    }
}

/// The executors the engine comes with, and these.
pub fn executors(more: impl IntoIterator<Item = Rc<Custom>>) -> Rc<NodeExecutorRegistry> {
    let registry = builtin_executors();
    for executor in more {
        registry.register(executor);
    }
    Rc::new(registry)
}

/// `completed()`.
pub fn completed() -> StepOutcome {
    StepOutcome::completed_data(orrery_base::JsonObject::new())
}

/// `parseWorkflow(source)`.
pub fn workflow(source: &str) -> WorkflowDefinition {
    parse_workflow(source, "workflow").expect("a workflow")
}

/// `{ workflowId, vars }`.
pub fn starting(workflow_id: &str, vars: Json) -> StartRunOptions {
    let Json::Object(vars) = vars else {
        panic!("vars are an object")
    };
    StartRunOptions {
        workflow_id: Some(workflow_id.to_owned()),
        vars: Some(vars),
        ..StartRunOptions::default()
    }
}

/// The first step of a run at this node.
#[track_caller]
pub fn step<'a>(state: &'a RunState, node_id: &str) -> &'a StepRun {
    let mut steps = state.step_order.iter().map(|id| &state.steps[id]);
    steps.find(|step| step.node_id == node_id).expect("a step at the node")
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

    /// `startRun({ workflowId })`.
    pub async fn open(&self, workflow_id: &str) -> String {
        let options = starting(workflow_id, json!({}));
        self.orchestrator.start_run(options, None).await.unwrap()
    }

    /// `startAndRun({ workflowId, vars })`.
    pub async fn start_and_run(&self, workflow_id: &str, vars: Json) -> RunState {
        let run_id = self.orchestrator.start_run(starting(workflow_id, vars), None).await;
        self.orchestrator.run(&run_id.unwrap()).await.unwrap()
    }

    /// The types of a run's events.
    pub async fn types(&self, run_id: &str) -> Vec<&'static str> {
        let events = self.orchestrator.stores().events.read(run_id).await.unwrap();
        events.iter().map(|event| event.event_type().as_str()).collect()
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
