//! One step of a run that is driven here.

use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Clock, JsonObject, Logger, Result};
use orrery_core::expr::{JsObject, JsValue, evaluate_expression};
use orrery_model::{AgentSelector, Artifact, ArtifactRef, ArtifactSpec, NodeDef, OrreryEvent, RunState, StepRun};
use orrery_model::{WorkflowDefinition, Workspace};
use orrery_run::Services;
use orrery_run::human_input::HumanInputPort;
use orrery_run::model::{AgentRegistry, EventDraft, TemplateRegistry, WorkflowRegistry};
use orrery_run::run_context::RunContext;
use orrery_run::step::*;
use orrery_store::Stores;

pub(super) struct Step {
    pub run: Rc<RunContext>,
    pub id: String,
    pub node_id: String,
    pub node: Rc<NodeDef>,
    pub workspace: Workspace,
    pub signal: AbortSignal,
    pub logger: Rc<dyn Logger>,
    pub clock: Rc<dyn Clock>,
    pub human_input: Rc<dyn HumanInputPort>,
    pub agents: Rc<AgentRegistry>,
    pub templates: Rc<TemplateRegistry>,
    pub workflows: Rc<WorkflowRegistry>,
    pub services: Services,
}

#[async_trait(?Send)]
impl StepContext for Step {
    fn run(&self) -> &Rc<RunContext> {
        &self.run
    }
    fn step(&self) -> StepRun {
        self.run.state.borrow().steps[&self.id].clone()
    }
    fn step_id(&self) -> &str {
        &self.id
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
        self.run.emit(event).await
    }
    async fn eval_context(&self, extra: Option<JsonObject>) -> Result<JsonObject> {
        self.run.eval_context(extra).await
    }
    async fn evaluate(&self, expression: &str, extra: Option<JsonObject>) -> Result<JsValue> {
        let context = JsValue::from(&self.eval_context(extra).await?);
        evaluate_expression(expression, &context, &Default::default())
    }
    /// Text as it is: a test's questions hold no expressions.
    async fn render(&self, body: &str, _: Option<JsObject>) -> Result<String> {
        assert!(!body.contains("{{"), "this step renders no template: {body}");
        Ok(body.to_owned())
    }
    async fn resolve_inputs(&self, _: &[ArtifactRef]) -> Result<Vec<Option<ResolvedArtifact>>> {
        unimplemented!("a test step has no input artifacts")
    }
    async fn record_artifact(&self, _: &ArtifactSpec, _: &str, _: RecordArtifact) -> Result<Artifact> {
        unimplemented!("a test step records no artifact")
    }
    async fn run_child(&self, _: ChildTarget, _: RunChildOptions) -> Result<RunState> {
        unimplemented!("a test step has no child runs")
    }
    async fn open_session(&self, _: &AgentSelector, _: StepSessionOptions) -> Result<StepSession> {
        unimplemented!("a test step has no agent")
    }
}
