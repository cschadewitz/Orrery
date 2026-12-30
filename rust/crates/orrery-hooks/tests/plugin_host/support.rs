//! A plugin host that a test writes itself, and a step of a real run for its executors.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{
    AbortController, AbortSignal, Clock, ErrorCode, FakeClock, Json, JsonObject, Logger, OrreryError, Promise, Result,
    json, silent_logger,
};
use orrery_core::expr::{EvalOptions, JsObject, JsValue, evaluate_expression};
use orrery_core::template::{RenderOptions, render_template};
use orrery_hooks::plugin_host::registered::RegisteredExecutor;
use orrery_hooks::plugin_host::{PluginExecutor, PluginHost, PluginHostProgram, StepCalls};
use orrery_js::json::{from_value, to_value};
use orrery_model::{
    AgentNodeSubagents, Artifact, ArtifactRecorded, ArtifactRef, ArtifactSpec, NodeDef, OrreryEvent, RunCreated,
    RunState, StepRun, StepScheduled, WorkflowDefinition, Workspace,
};
use orrery_run::Services;
use orrery_run::human_input::{HumanAnswer, HumanInputPort, HumanInputQuery};
use orrery_run::model::{
    AgentRegistry, AgentSelector, EventDraft, OpenSessionSubagent, TemplateRegistry, WorkflowRegistry,
};
use orrery_run::orchestrator::{ForkPoint, StepFork};
use orrery_run::run_context::{RunContext, RunContextDeps, WorkItemProjectionSink};
use orrery_run::step::{
    ArtifactProvenanceInput, ChildTarget, NodeExecutor, NodeExecutorRegistry, RecordArtifact, ResolvedArtifact,
    RunChildOptions, StepContext, StepOutcome, StepSession, StepSessionOptions,
};
use orrery_schema::Parse;
use orrery_store::{ExecutionInputs, Stores, memory_stores};
use orrery_testkit::Lines;

pub fn program(mode: &str, methods: Option<&str>) -> PluginHostProgram {
    let peer = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/plugin_host/peer.mjs");
    let args = [peer, mode].into_iter().chain(methods);
    PluginHostProgram {
        node: std::env::var("ORRERY_ORACLE_NODE").unwrap_or_else(|_| "node".to_owned()),
        args: args.map(str::to_owned).collect(),
        ..PluginHostProgram::default()
    }
}

/// A host that answers with `methods`, the text of a JavaScript object of functions.
pub async fn plugins(methods: &str) -> PluginHost {
    PluginHost::start(&program("plain", Some(methods)), silent_logger())
        .await
        .unwrap()
}

/// Wait until the host has read all it was sent, and the daemon all it had sent before.
pub async fn caught_up(host: &PluginHost) {
    host.call("nothing", json!({}), None).await.unwrap();
}

struct NoWorkItems;

#[async_trait(?Send)]
impl WorkItemProjectionSink for NoWorkItems {
    async fn project(&self, _: &Stores, _: &RunState, _: &str, _: &str) -> Result<()> {
        Ok(())
    }
}

/// A port that keeps what it is asked, and answers what the test says.
#[derive(Default)]
pub struct Asked {
    pub queries: RefCell<Vec<Rc<HumanInputQuery>>>,
    pub answer: RefCell<Option<Result<Option<String>>>>,
}

impl HumanInputPort for Asked {
    fn ask(&self, query: Rc<HumanInputQuery>) -> Result<HumanAnswer> {
        self.queries.borrow_mut().push(query.clone());
        if let Some(answer) = self.answer.borrow().clone() {
            return Ok(Promise::resolved(answer));
        }
        let signal = query.signal.clone().unwrap();
        Ok(Promise::spawn(
            async move { Ok(Some(signal.wait().await.to_js_string())) },
        ))
    }
}

/// A step that has just started in a run over memory stores. What an orchestrator would do for it is
/// kept for the test to look at.
pub struct TestStep {
    pub run: Rc<RunContext>,
    pub stop: AbortController,
    pub lines: Rc<Lines>,
    pub asked: Rc<Asked>,
    pub children: RefCell<Vec<(ChildTarget, RunChildOptions)>>,
    pub agents: Rc<AgentRegistry>,
    pub templates: Rc<TemplateRegistry>,
    pub workflows: Rc<WorkflowRegistry>,
    node: Rc<NodeDef>,
    signal: AbortSignal,
    logger: Rc<dyn Logger>,
    clock: Rc<dyn Clock>,
    stores: Rc<Stores>,
    workspace: Workspace,
    human_input: Rc<dyn HumanInputPort>,
    services: Services,
    artifacts: Cell<u32>,
}

pub const STEP: &str = "step_1";
/// A value the run keeps out of its log and its lines.
pub const SECRET: &str = "hunter2-hunter2";

impl TestStep {
    pub async fn new(node: Json) -> Rc<TestStep> {
        Self::with_overrides(node, None).await
    }

    pub async fn with_overrides(node: Json, overrides: Option<Json>) -> Rc<TestStep> {
        let definition = json!({
            "id": "test", "version": "1", "name": "test", "start": "work",
            "nodes": { "work": node, "end": { "type": "end", "outcome": "success" } },
            "edges": [{ "from": "work", "to": "end" }],
        });
        let definition = Arc::new(WorkflowDefinition::parse(&definition).unwrap());
        let clock: Rc<dyn Clock> = Rc::new(FakeClock::new());
        let stores = Rc::new(memory_stores(Some(clock.clone())));
        let workspace = Workspace::new("local".to_owned(), "/work".to_owned());
        let vars = |key: &str| IndexMap::from([("topic".to_owned(), json!("tides")), ("key".to_owned(), json!(key))]);
        let inputs = ExecutionInputs::new(
            vec!["key".to_owned()],
            vec![json!(SECRET)],
            "run_1".to_owned(),
            "test".to_owned(),
            "1".to_owned(),
            vars(SECRET),
        );
        stores.execution.put_inputs(inputs).await.unwrap();
        let mut created = RunCreated::new("test".to_owned(), "1".to_owned(), workspace.clone(), vars("withheld"));
        created.execution_inputs_stored = true;
        created.overrides = overrides.map(|overrides| from_value(overrides).unwrap());
        let created = EventDraft::from(created).for_run("run_1");
        stores.events.append(created).await.unwrap();
        let lines = Lines::new();
        let deps = RunContextDeps {
            stores: stores.clone(),
            clock: clock.clone(),
            logger: lines.clone(),
            load_state: Rc::new(|_| unreachable!("the run is alone")),
            work_items: Rc::new(NoWorkItems),
        };
        let run = RunContext::load("run_1", definition.clone(), deps).await.unwrap();
        let node = Rc::new(definition.nodes["work"].clone());
        let node_type = node.r#type().to_owned();
        let scheduled = StepScheduled::new(STEP.to_owned(), "work".to_owned(), node_type, 1);
        run.emit(scheduled).await.unwrap();
        let stop = AbortController::new();
        let asked = Rc::new(Asked::default());
        Rc::new(TestStep {
            signal: stop.signal(),
            stop,
            logger: run
                .logger()
                .child(JsonObject::from_iter([("step".to_owned(), json!("work"))])),
            lines,
            human_input: asked.clone(),
            asked,
            children: RefCell::default(),
            agents: Rc::new(AgentRegistry::new(clock.clone())),
            templates: Rc::default(),
            workflows: Rc::default(),
            node,
            clock,
            stores,
            workspace,
            services: Services::default(),
            artifacts: Cell::default(),
            run,
        })
    }

    /// The payloads of one type of event in the run's log.
    pub async fn events(&self, kind: &str) -> Vec<Json> {
        let events = self.stores.events.read(&self.run.id).await.unwrap();
        let events = events.iter().map(to_value).filter(|event| event["type"] == kind);
        events.map(|event| event["payload"].clone()).collect()
    }

    /// Run `execute`, the text of a JavaScript function `(ctx, step, id) => outcome`, as the executor of
    /// this step's node: `ctx("render", { … })` is a call of `ctx.render`, and gives the whole answer.
    pub async fn execute(self: &Rc<Self>, execute: &str) -> Result<StepOutcome> {
        self.execute_beside(execute, NodeExecutorRegistry::new()).await
    }

    /// The same, for an executor that uses `builtins`.
    pub async fn execute_beside(self: &Rc<Self>, execute: &str, builtins: NodeExecutorRegistry) -> Result<StepOutcome> {
        let host = plugins(&executing(execute)).await;
        let steps = StepCalls::new(&host, Rc::new(builtins), silent_logger());
        steps.booted(&self.agents, &self.workflows, &self.templates);
        let executor = executor(&host, self.node.r#type(), &steps);
        executor.execute(self.clone()).await
    }
}

/// The host's methods for one executor.
pub fn executing(execute: &str) -> String {
    format!(
        r#"{{ "executor.execute": ({{ step }}, id) => {{
            const ctx = (method, params) => get(`ctx.${{method}}`, {{ ctx: step.ctx, ...params }});
            return ({execute})(ctx, step, id);
        }} }}"#
    )
}

pub fn executor(host: &PluginHost, node_type: &str, steps: &StepCalls) -> Rc<dyn NodeExecutor> {
    let registered = RegisteredExecutor {
        executor: 1,
        node_type: node_type.to_owned(),
        validates: true,
    };
    PluginExecutor::new(host, &registered, steps)
}

/// The `data` of a completed outcome.
#[track_caller]
pub fn data(outcome: Result<StepOutcome>) -> Json {
    match outcome.unwrap() {
        StepOutcome::Completed { result } => to_value(&result.data),
        other => panic!("not completed: {other:?}"),
    }
}

impl TestStep {
    async fn store(
        &self,
        spec: &ArtifactSpec,
        media_type: &str,
        bytes: Vec<u8>,
        extra: ArtifactProvenanceInput,
    ) -> Result<Artifact> {
        self.artifacts.set(self.artifacts.get() + 1);
        let artifact = json!({
            "id": format!("art_{}", self.artifacts.get()),
            "kind": spec.kind,
            "name": spec.name.as_ref().unwrap_or(&spec.kind),
            "mediaType": media_type,
            "contentHash": orrery_sys::crypto::sha256_hex(&bytes),
            "size": bytes.len(),
            "version": 1,
            "producedBy": { "runId": "run_1", "stepRunId": STEP, "nodeId": "work", "agentId": extra.agent_id },
            "parents": extra.parents.unwrap_or_default(),
            "data": {},
            "path": extra.path,
            "createdAt": self.clock.iso_now(),
        });
        let artifact: Artifact = from_value(artifact).unwrap();
        self.stores.artifacts.put(artifact.clone(), bytes).await?;
        let recorded = ArtifactRecorded {
            step_run_id: STEP.to_owned(),
            artifact: artifact.clone(),
        };
        self.run.emit(recorded).await?;
        Ok(artifact)
    }
}

#[async_trait(?Send)]
impl StepContext for TestStep {
    fn run(&self) -> &Rc<RunContext> {
        &self.run
    }

    fn step(&self) -> StepRun {
        self.run.state.borrow().steps[STEP].clone()
    }

    fn step_id(&self) -> &str {
        STEP
    }

    fn node_id(&self) -> &str {
        "work"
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
        Some(25)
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

    async fn evaluate(&self, expression: &str, extra: Option<JsonObject>) -> Result<JsValue> {
        let context = JsValue::from(&self.eval_context(extra).await?);
        evaluate_expression(expression, &context, &EvalOptions::default())
    }

    async fn render(&self, body: &str, extra: Option<JsObject>) -> Result<String> {
        let context = self.eval_context(None).await?;
        let own = context
            .iter()
            .map(|(name, value)| (Rc::from(name.as_str()), value.into()));
        let mut context: JsObject = own.collect();
        context.extend(extra.into_iter().flatten());
        render_template(body, &JsValue::Object(Rc::new(context)), &RenderOptions::default())
    }

    async fn resolve_inputs(&self, refs: &[ArtifactRef]) -> Result<Vec<Option<ResolvedArtifact>>> {
        let visible = self.run.visible_artifacts().await?;
        let mut resolved = Vec::new();
        for wanted in refs {
            let artifact = wanted.name.as_ref().and_then(|name| visible.get(name)).cloned();
            if artifact.is_none() && wanted.required {
                return Err(OrreryError::new(
                    ErrorCode::ArtifactMissing,
                    "required input artifact not found",
                ));
            }
            resolved.push(match artifact {
                Some(artifact) => Some(ResolvedArtifact {
                    content: self.stores.artifacts.content(&artifact.id).await?,
                    artifact,
                }),
                None => None,
            });
        }
        Ok(resolved)
    }

    async fn record_artifact(&self, spec: &ArtifactSpec, content: &str, extra: RecordArtifact) -> Result<Artifact> {
        let content = match &extra.json {
            Some(value) => orrery_js::json::stringify(value),
            None => self.run.redact_runtime_text(content.to_owned()),
        };
        if let Some(refused) = extra.check.and_then(|check| check(&content)) {
            return Err(OrreryError::new(ErrorCode::ArtifactInvalid, refused));
        }
        let provenance = ArtifactProvenanceInput {
            path: extra.path,
            parents: extra.parents,
            agent_session_id: extra.agent_session_id,
            agent_id: extra.agent_id,
        };
        self.store(spec, "text/markdown", content.into_bytes(), provenance)
            .await
    }

    async fn record_binary_artifact(
        &self,
        spec: &ArtifactSpec,
        media_type: &str,
        bytes: Vec<u8>,
        extra: ArtifactProvenanceInput,
    ) -> Result<Artifact> {
        self.store(spec, media_type, bytes, extra).await
    }

    /// A child of branch `wait` runs until it is told to stop.
    async fn run_child(&self, target: ChildTarget, options: RunChildOptions) -> Result<RunState> {
        let waits = options.branch.as_deref() == Some("wait");
        let signal = options.signal.clone().unwrap();
        self.children.borrow_mut().push((target, options));
        let mut state = self.run.state.borrow().clone();
        state.run.id = "run_child".to_owned();
        if waits {
            state.run.id = signal.wait().await.to_js_string();
        }
        Ok(state)
    }

    async fn open_session(&self, _: &AgentSelector, _: StepSessionOptions) -> Result<StepSession> {
        Err(OrreryError::plain("no session here"))
    }

    async fn prepare_fork(&self, from: &str, _: ForkPoint) -> Option<Result<StepFork>> {
        Some(Err(OrreryError::plain(format!("no fork of {from}"))))
    }

    fn resolve_subagents(&self, _: &[AgentNodeSubagents]) -> Option<Result<Vec<OpenSessionSubagent>>> {
        Some(Err(OrreryError::plain("no subagents")))
    }
}
