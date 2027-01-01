//! A step context for one executor, without an orchestrator: what the step's inputs are is given, and
//! what it records is kept.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{AbortController, AbortSignal, Clock, FakeClock, Json, JsonObject, Logger, Result, json};
use orrery_core::expr::{JsObject, JsValue};
use orrery_model::generated::model_workflow::NodeDef;
use orrery_model::{
    AgentSelector, Artifact, ArtifactRef, ArtifactSpec, OrreryEvent, RunCreated, RunState, StepRun, WorkflowDefinition,
    Workspace,
};
use orrery_run::Services;
use orrery_run::human_input::{HumanInputPort, PausingHumanInput};
use orrery_run::model::{AgentRegistry, EventDraft, TemplateRegistry, WorkflowRegistry};
use orrery_run::run_context::{RunContext, RunContextDeps, WorkItemProjectionSink};
use orrery_run::step::{
    ArtifactProvenanceInput, ChildTarget, RecordArtifact, ResolvedArtifact, RunChildOptions, StepContext, StepSession,
    StepSessionOptions,
};
use orrery_schema::Parse as _;
use orrery_store::{Stores, memory_stores};
use orrery_testkit::Lines;

pub const RUN: &str = "run_1";
/// What the first artifact of a step is called.
pub const RECORDED: &str = "art_9";

type Resolve = Rc<dyn Fn() -> Result<Vec<Option<ResolvedArtifact>>>>;

pub struct RecordedArtifact {
    pub spec: ArtifactSpec,
    pub content: String,
    pub parents: Option<Vec<String>>,
}

pub struct TestStep {
    pub cancel: AbortController,
    pub lines: Rc<Lines>,
    pub recorded: RefCell<Vec<RecordedArtifact>>,
    resolve: Resolve,
    run: Rc<RunContext>,
    node: Rc<NodeDef>,
    node_id: String,
    workspace: Workspace,
    signal: AbortSignal,
    logger: Rc<dyn Logger>,
    clock: Rc<dyn Clock>,
    human_input: Rc<dyn HumanInputPort>,
    agents: Rc<AgentRegistry>,
    templates: Rc<TemplateRegistry>,
    workflows: Rc<WorkflowRegistry>,
    services: Services,
}

struct NoWorkItems;

#[async_trait(?Send)]
impl WorkItemProjectionSink for NoWorkItems {
    async fn project(&self, _: &Stores, _: &RunState, _: &str, _: &str) -> Result<()> {
        Ok(())
    }
}

impl TestStep {
    /// A step of `node`, in a run of a workflow that has only it. `resolve` answers `resolve_inputs`.
    pub async fn new(
        node_id: &str,
        node: Json,
        resolve: impl Fn() -> Result<Vec<Option<ResolvedArtifact>>> + 'static,
    ) -> Rc<TestStep> {
        let clock: Rc<dyn Clock> = Rc::new(FakeClock::new());
        let stores = Rc::new(memory_stores(Some(clock.clone())));
        let workspace = Workspace::new("local".to_owned(), "/work".to_owned());
        let created = RunCreated::new("test".to_owned(), "1".to_owned(), workspace.clone(), IndexMap::new());
        let created = EventDraft::from(created).for_run(RUN);
        stores.events.append(created).await.unwrap();
        let lines = Lines::new();
        let deps = RunContextDeps {
            stores,
            clock: clock.clone(),
            logger: lines.clone(),
            load_state: Rc::new(|_| unreachable!("a test step reads no other run")),
            work_items: Rc::new(NoWorkItems),
        };
        let definition = json!({
            "id": "test", "version": "1", "name": "test", "start": "start",
            "nodes": { "start": { "type": "start" } }, "edges": [],
        });
        let definition = WorkflowDefinition::parse(&definition).unwrap();
        let cancel = AbortController::new();
        Rc::new(TestStep {
            signal: cancel.signal(),
            cancel,
            logger: lines.clone(),
            lines,
            recorded: RefCell::default(),
            resolve: Rc::new(resolve),
            run: RunContext::load(RUN, Arc::new(definition), deps).await.unwrap(),
            node: Rc::new(orrery_js::json::from_value(node).unwrap()),
            node_id: node_id.to_owned(),
            workspace,
            agents: Rc::new(AgentRegistry::new(clock.clone())),
            clock,
            human_input: Rc::new(PausingHumanInput),
            templates: Rc::default(),
            workflows: Rc::default(),
            services: Services::default(),
        })
    }
}

#[async_trait(?Send)]
impl StepContext for TestStep {
    fn run(&self) -> &Rc<RunContext> {
        &self.run
    }
    fn step(&self) -> StepRun {
        unreachable!("a test step has no record of its own")
    }
    fn step_id(&self) -> &str {
        "step_1"
    }
    fn node_id(&self) -> &str {
        &self.node_id
    }
    fn node(&self) -> &Rc<NodeDef> {
        &self.node
    }
    fn definition(&self) -> &Arc<WorkflowDefinition> {
        &self.run.definition
    }
    fn workspace(&self) -> &Workspace {
        &self.workspace
    }
    fn signal(&self) -> &AbortSignal {
        &self.signal
    }
    fn logger(&self) -> &Rc<dyn Logger> {
        &self.logger
    }
    fn clock(&self) -> &Rc<dyn Clock> {
        &self.clock
    }
    fn artifact_watch_poll_ms(&self) -> Option<i64> {
        None
    }
    fn stores(&self) -> &Rc<Stores> {
        self.run.stores()
    }
    fn agents(&self) -> &Rc<AgentRegistry> {
        &self.agents
    }
    fn templates(&self) -> &Rc<TemplateRegistry> {
        &self.templates
    }
    fn workflows(&self) -> &Rc<WorkflowRegistry> {
        &self.workflows
    }
    fn human_input(&self) -> &Rc<dyn HumanInputPort> {
        &self.human_input
    }
    fn services(&self) -> &Services {
        &self.services
    }

    async fn emit(&self, event: EventDraft) -> Result<OrreryEvent> {
        self.stores().events.append(event.for_run(RUN)).await
    }
    async fn eval_context(&self, _: Option<JsonObject>) -> Result<JsonObject> {
        unreachable!("a test step evaluates nothing")
    }
    async fn evaluate(&self, _: &str, _: Option<JsonObject>) -> Result<JsValue> {
        unreachable!("a test step evaluates nothing")
    }
    /// Text as it is: a test's templates hold no expressions.
    async fn render(&self, body: &str, _: Option<JsObject>) -> Result<String> {
        Ok(body.to_owned())
    }
    async fn resolve_inputs(&self, _: &[ArtifactRef]) -> Result<Vec<Option<ResolvedArtifact>>> {
        (self.resolve)()
    }
    async fn record_artifact(&self, spec: &ArtifactSpec, content: &str, extra: RecordArtifact) -> Result<Artifact> {
        self.recorded.borrow_mut().push(RecordedArtifact {
            spec: spec.clone(),
            content: content.to_owned(),
            parents: extra.parents,
        });
        Ok(artifact(
            RECORDED,
            spec.name.as_deref().unwrap_or(&spec.kind),
            &spec.kind,
            content,
        )
        .artifact)
    }
    async fn record_binary_artifact(
        &self,
        _: &ArtifactSpec,
        _: &str,
        _: Vec<u8>,
        _: ArtifactProvenanceInput,
    ) -> Result<Artifact> {
        unreachable!("a test step records text")
    }
    async fn run_child(&self, _: ChildTarget, _: RunChildOptions) -> Result<RunState> {
        unreachable!("a test step has no child runs")
    }
    async fn open_session(&self, _: &AgentSelector, _: StepSessionOptions) -> Result<StepSession> {
        unreachable!("a test step has no agent")
    }
}

/// The first version of an artifact, with its content.
pub fn artifact(id: &str, name: &str, kind: &str, content: &str) -> ResolvedArtifact {
    let artifact = json!({
        "id": id, "name": name, "kind": kind, "mediaType": "text/markdown", "version": 1,
        "contentHash": "0123456789abcdef".repeat(4), "size": orrery_js::string::len(content),
        "producedBy": { "runId": RUN, "stepRunId": "step_0", "nodeId": "earlier" },
        "parents": [], "data": {}, "createdAt": "2026-01-01T00:00:00.000Z",
    });
    ResolvedArtifact {
        artifact: orrery_js::json::from_value(artifact).unwrap(),
        content: content.to_owned(),
    }
}
