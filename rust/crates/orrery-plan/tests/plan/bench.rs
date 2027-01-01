//! A step of a real run over memory stores, without an orchestrator: its child runs are what the test says.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_base::{AbortController, AbortSignal, Clock, JsonObject, LocalBoxFuture, Logger, OrreryError, Result};
use orrery_core::expr::{JsObject, JsValue};
use orrery_core::template::{RenderOptions, TemplateRegistry, render_template};
use orrery_core::workflow::{WorkflowRegistry, parse_workflow};
use orrery_js::json::{self, Value, json, to_value};
use orrery_model::{
    Artifact, ArtifactRecorded, ArtifactRef, ArtifactSpec, ChildFinished, ChildSpawned, NodeDef, OrreryEvent,
    RunCreated, RunOutcome, RunState, RunStatus, StepRun, StepScheduled, WorkflowDefinition, Workspace,
};
use orrery_plan::PlanService;
use orrery_run::Services;
use orrery_run::human_input::{HumanInputPort, PausingHumanInput};
use orrery_run::model::{AgentRegistry, AgentSelector, EventDraft, Stores};
use orrery_run::run_context::{RunContext, RunContextDeps, WorkItemProjectionSink};
use orrery_run::step::{
    ArtifactProvenanceInput, ChildTarget, NodeExecutor, RecordArtifact, ResolvedArtifact, RunChildOptions, StepContext,
    StepOutcome, StepSession, StepSessionOptions,
};
use orrery_store::{Lease, LeaseRequest};
use orrery_testkit::Lines;

use crate::support::Fixture;

/// How a child run of a test ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ending {
    Done,
    Failed,
    Cancelled,
    Paused,
}

/// What a child run does: given its slug and the signal its parent can stop it with.
pub type Work = Rc<dyn Fn(String, AbortSignal) -> LocalBoxFuture<'static, Ending>>;

pub struct Bench {
    run: Rc<RunContext>,
    step_id: String,
    node_id: String,
    node: Rc<NodeDef>,
    definition: Arc<WorkflowDefinition>,
    workspace: Workspace,
    stop: AbortController,
    signal: AbortSignal,
    logger: Rc<dyn Logger>,
    pub lines: Rc<Lines>,
    clock: Rc<dyn Clock>,
    stores: Rc<Stores>,
    agents: Rc<AgentRegistry>,
    templates: Rc<TemplateRegistry>,
    workflows: Rc<WorkflowRegistry>,
    human_input: Rc<dyn HumanInputPort>,
    services: Services,
    work: Work,
    children: Cell<usize>,
    /// The workflow and vars of every child run started.
    pub started: RefCell<Vec<(String, JsonObject)>>,
}

pub struct RunOf<'a> {
    pub id: &'a str,
    pub request_id: Option<&'a str>,
    pub work_item_id: Option<&'a str>,
    pub vars: Value,
}

impl Default for RunOf<'_> {
    fn default() -> Self {
        RunOf {
            id: "run_1",
            request_id: Some("req_1"),
            work_item_id: None,
            vars: json!({}),
        }
    }
}

/// Every child run succeeds at once.
pub fn succeeds() -> Work {
    Rc::new(|_, _| Box::pin(async { Ending::Done }))
}

impl Bench {
    /// A run that has just started the node `step`, which is `node`.
    pub async fn new(f: &Fixture, of: RunOf<'_>, node: Value, work: Work) -> Rc<Bench> {
        let mut workflow = json!({
            "id": "test",
            "name": "test",
            "start": "s",
            "nodes": { "s": { "type": "start" }, "e": { "type": "end", "outcome": "success" } },
            "edges": [{ "from": "s", "to": "step" }, { "from": "step", "to": "e" }],
        });
        workflow["nodes"]["step"] = node;
        let definition = Arc::new(parse_workflow(&json::stringify(&workflow), "test").unwrap());
        let workspace: Workspace = json::from_value(json!({ "hostId": "local", "cwd": "/w" })).unwrap();
        let vars = of.vars.as_object().unwrap().clone().into_iter().collect();
        let mut created = RunCreated::new("test".to_owned(), "1".to_owned(), workspace.clone(), vars);
        created.request_id = of.request_id.map(str::to_owned);
        created.work_item_id = of.work_item_id.map(str::to_owned);
        let created: EventDraft = created.into();
        f.stores.events.append(created.for_run(of.id)).await.unwrap();
        let lines = Lines::new();
        let clock: Rc<dyn Clock> = f.clock.clone();
        let deps = RunContextDeps {
            stores: f.stores.clone(),
            clock: clock.clone(),
            logger: lines.clone(),
            load_state: Rc::new(|id| Box::pin(async move { Err(OrreryError::plain(format!("no run {id}"))) })),
            work_items: Rc::new(f.plan.clone()) as Rc<dyn WorkItemProjectionSink>,
        };
        let run = RunContext::load(of.id, definition.clone(), deps).await.unwrap();
        let mut services = Services::default();
        services.insert::<PlanService>(Rc::new(f.plan.clone()));
        let stop = AbortController::new();
        let node = Rc::new(definition.nodes["step"].clone());
        let bench = Bench {
            step_id: format!("step_{}", of.id),
            node_id: "step".to_owned(),
            workspace,
            signal: stop.signal(),
            stop,
            logger: lines.clone(),
            lines,
            clock,
            stores: f.stores.clone(),
            agents: Rc::new(AgentRegistry::default()),
            templates: Rc::new(TemplateRegistry::default()),
            workflows: Rc::new(WorkflowRegistry::default()),
            human_input: Rc::new(PausingHumanInput),
            services,
            work,
            children: Cell::new(0),
            started: RefCell::default(),
            run,
            node,
            definition,
        };
        bench.schedule(1).await;
        Rc::new(bench)
    }

    async fn schedule(&self, attempt: i64) {
        let node_type = self.node.r#type().to_owned();
        let scheduled = StepScheduled::new(self.step_id.clone(), self.node_id.clone(), node_type, attempt);
        self.run.emit(scheduled).await.unwrap();
    }

    /// The same node again, after the attempt so far was cut short.
    pub async fn again(self: Rc<Self>, work: Work) -> Rc<Bench> {
        let Ok(mut bench) = Rc::try_unwrap(self) else {
            panic!("the first attempt still runs")
        };
        bench.step_id = format!("{}_again", bench.step_id);
        bench.work = work;
        bench.schedule(2).await;
        Rc::new(bench)
    }

    /// Take the run's lease, under which it writes from now on.
    pub async fn takes_its_lease(&self) -> Lease {
        let request = LeaseRequest {
            resource: format!("run:{}", self.run.id),
            holder: "bench".to_owned(),
            ttl_ms: None,
            note: None,
        };
        let lease = self.stores.leases.acquire(request).await.unwrap();
        self.run.lease.replace(Some(lease.clone()));
        lease
    }

    pub fn cancel(&self) {
        self.stop.abort("cancelled");
    }

    pub fn vars(&self) -> Value {
        to_value(&self.run.state.borrow().run.vars)
    }

    /// An artifact that an earlier step of the run wrote.
    pub async fn holds(&self, name: &str, kind: &str, data: Value) -> Artifact {
        let spec = ArtifactSpec {
            name: Some(name.to_owned()),
            ..ArtifactSpec::new(kind.to_owned(), format!("{name}.md"))
        };
        let extra = RecordArtifact {
            json: Some(data),
            ..RecordArtifact::default()
        };
        self.record_artifact(&spec, "body", extra).await.unwrap()
    }

    /// The payloads of one type of event in the run's log.
    pub async fn events(&self, kind: &str) -> Vec<Value> {
        let events = self.stores.events.read(&self.run.id).await.unwrap();
        let events = events.iter().map(to_value).filter(|event| event["type"] == kind);
        events.map(|event| event["payload"].clone()).collect()
    }

    pub async fn execute(self: &Rc<Self>, executor: &dyn NodeExecutor) -> Outcome {
        assert_eq!(executor.node_type(), self.node.r#type());
        Outcome(executor.execute(self.clone()).await.unwrap())
    }
}

/// What a step answered, for a test to look into.
#[derive(Debug)]
pub struct Outcome(pub StepOutcome);

impl Outcome {
    /// `{ choice, data, artifactIds }` of a completed step.
    #[track_caller]
    pub fn completed(&self) -> Value {
        match &self.0 {
            StepOutcome::Completed { result } => to_value(result),
            other => panic!("not completed: {other:?}"),
        }
    }

    /// The code, message and details of a failed step.
    #[track_caller]
    pub fn failed(&self) -> (String, String, Value) {
        match &self.0 {
            StepOutcome::Failed { error, .. } => {
                let details = error.details.clone().map_or(Value::Null, Value::Object);
                (error.code.as_str().to_owned(), error.message.clone(), details)
            }
            other => panic!("not failed: {other:?}"),
        }
    }

    #[track_caller]
    pub fn paused(&self) -> &str {
        match &self.0 {
            StepOutcome::Paused { reason, .. } => reason,
            other => panic!("not paused: {other:?}"),
        }
    }
}

#[async_trait(?Send)]
impl StepContext for Bench {
    fn run(&self) -> &Rc<RunContext> {
        &self.run
    }

    fn step(&self) -> StepRun {
        self.run.state.borrow().steps[&self.step_id].clone()
    }

    fn step_id(&self) -> &str {
        &self.step_id
    }

    fn node_id(&self) -> &str {
        &self.node_id
    }

    fn node(&self) -> &Rc<NodeDef> {
        &self.node
    }

    fn definition(&self) -> &Arc<WorkflowDefinition> {
        &self.definition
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
        &self.stores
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

    async fn evaluate(&self, expression: &str, _extra: Option<JsonObject>) -> Result<JsValue> {
        panic!("a plan step evaluates nothing: {expression}")
    }

    async fn render(&self, body: &str, extra: Option<JsObject>) -> Result<String> {
        assert!(extra.is_none(), "a plan step adds nothing to a template");
        let context = self.eval_context(None).await?;
        render_template(body, &JsValue::from(&context), &RenderOptions::default())
    }

    async fn resolve_inputs(&self, refs: &[ArtifactRef]) -> Result<Vec<Option<ResolvedArtifact>>> {
        let visible = self.run.visible_artifacts().await?;
        let mut found = Vec::new();
        for wanted in refs {
            let fits = |artifact: &&Artifact| {
                wanted.name.as_ref().is_none_or(|name| *name == artifact.name)
                    && wanted.kind.as_ref().is_none_or(|kind| *kind == artifact.kind)
            };
            let artifact = visible.values().find(fits).cloned();
            if artifact.is_none() && wanted.required {
                return Err(OrreryError::plain(format!("required artifact missing: {wanted:?}")));
            }
            found.push(match artifact {
                Some(artifact) => Some(ResolvedArtifact {
                    content: self.stores.artifacts.content(&artifact.id).await?,
                    artifact,
                }),
                None => None,
            });
        }
        Ok(found)
    }

    async fn record_artifact(&self, spec: &ArtifactSpec, content: &str, extra: RecordArtifact) -> Result<Artifact> {
        let name = spec.name.clone().unwrap_or_else(|| spec.kind.clone());
        let version = self.run.next_artifact_version(&name).await?;
        let mut artifact = json!({
            "id": format!("art_{name}_{version}"),
            "kind": spec.kind,
            "name": name,
            "mediaType": "text/markdown",
            "contentHash": format!("{name}_{version}"),
            "size": content.len(),
            "version": version,
            "producedBy": { "runId": self.run.id, "stepRunId": self.step_id },
            "parents": [],
            "data": extra.json.unwrap_or_else(|| json!({})),
            "createdAt": self.clock.iso_now(),
        });
        if let Some(path) = extra.path {
            artifact["path"] = path.into();
        }
        let artifact: Artifact = json::from_value(artifact).expect("an artifact");
        self.stores
            .artifacts
            .put(artifact.clone(), content.as_bytes().to_vec())
            .await?;
        self.run
            .emit(ArtifactRecorded {
                step_run_id: self.step_id.clone(),
                artifact: artifact.clone(),
            })
            .await?;
        Ok(artifact)
    }

    async fn record_binary_artifact(
        &self,
        _: &ArtifactSpec,
        _: &str,
        _: Vec<u8>,
        _: ArtifactProvenanceInput,
    ) -> Result<Artifact> {
        unreachable!("a plan step records text")
    }

    async fn run_child(&self, target: ChildTarget, options: RunChildOptions) -> Result<RunState> {
        let ChildTarget::Workflow(workflow) = target else {
            panic!("a plan step starts registered workflows")
        };
        self.children.set(self.children.get() + 1);
        let child_id = format!("{}_child_{}", self.run.id, self.children.get());
        let slug = options.branch.expect("a branch");
        let mut spawned = ChildSpawned::new(self.step_id.clone(), child_id.clone());
        spawned.branch = Some(slug.clone());
        spawned.work_item_id = options.work_item_id;
        self.run.emit(spawned).await?;
        self.started
            .borrow_mut()
            .push((workflow, options.vars.unwrap_or_default()));
        let ending = (self.work)(slug, options.signal.expect("a signal")).await;
        let (status, outcome) = match ending {
            Ending::Done => (RunStatus::Completed, Some(RunOutcome::Success)),
            Ending::Failed => (RunStatus::Failed, None),
            Ending::Cancelled => (RunStatus::Cancelled, None),
            Ending::Paused => (RunStatus::Paused, None),
        };
        if ending != Ending::Paused {
            let mut finished = ChildFinished::new(self.step_id.clone(), child_id.clone(), status);
            finished.outcome = outcome;
            self.run.emit(finished).await?;
        }
        let mut state = self.run.state.borrow().clone();
        state.run.id = child_id;
        state.run.status = status;
        state.run.outcome = outcome;
        Ok(state)
    }

    async fn open_session(&self, _selector: &AgentSelector, _options: StepSessionOptions) -> Result<StepSession> {
        panic!("a plan step opens no session")
    }
}
