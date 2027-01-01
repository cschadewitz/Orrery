//! What a plugin's executor asks of its step while it runs: the `ctx.*` calls of the plugin host, and the
//! log lines of plugins.
//!
//! The host gets the plain parts of a step's context when the executor is started, and a number that names
//! the step in its calls back. Each answer has the step, and after a call that may have changed it the
//! run's state too, so the plugin sees them as they are now. Once the executor has answered the number
//! names nothing, and a call with it is refused.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Clock, ErrorCode, Json, JsonObject, LocalBoxFuture, LogLevel, Logger, OrreryError};
use orrery_base::{Result, json};
use orrery_core::expr::{JsObject, JsValue};
use orrery_js::buffer::{from_base64, to_base64};
use orrery_js::json::{from_value, to_value};
use orrery_model::{AgentNodeSubagents, OrreryEventType};
use orrery_run::Services;
use orrery_run::human_input::HumanInputPort;
use orrery_run::model::{
    AgentRegistry, AgentSelector, Artifact, ArtifactRef, ArtifactSpec, EventDraft, NodeDef, OpenSessionSubagent,
    OrreryEvent, RunOverrides, RunState, StepRun, Stores, TemplateRegistry, WorkflowDefinition, WorkflowGraph,
    WorkflowRegistry, Workspace,
};
use orrery_run::orchestrator::{ForkPoint, StepFork};
use orrery_run::run_context::RunContext;
use orrery_run::step::{
    ArtifactProvenanceInput, ChildTarget, NodeExecutorRegistry, RecordArtifact, ResolvedArtifact, RunChildOptions,
    StepContext, StepSession, StepSessionOptions,
};
use orrery_schema::Parse;
use orrery_store::{ArtifactQuery, EventRange};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::client::{Answer, HostCall, PluginHost};
use super::executor::write_outcome;
use super::human_input::{read_query, unanswered};

/// The registries the host has its own copies of. Weak, because agent hosts of plugins hold the host.
struct Booted {
    agents: Weak<AgentRegistry>,
    workflows: Weak<WorkflowRegistry>,
    templates: Weak<TemplateRegistry>,
}

struct Inner {
    host: PluginHost,
    builtins: Rc<NodeExecutorRegistry>,
    booted: RefCell<Option<Booted>>,
    /// The steps whose executor is running in the host, by the number it knows them by.
    steps: RefCell<HashMap<u64, Rc<dyn StepContext>>>,
    last: Cell<u64>,
}

/// Serves the calls of steps that run in the plugin host. Clones are the same.
///
/// The host's handlers do not keep it: every [`PluginExecutor`](super::PluginExecutor) does, and without
/// one there is no step to ask about.
#[derive(Clone)]
pub struct StepCalls(Rc<Inner>);

impl StepCalls {
    /// `builtins` are the daemon's own executors, which a plugin may wrap: never the registry that the
    /// plugins' executors go into. `logger` is the daemon's, for lines that belong to no step.
    pub fn new(host: &PluginHost, builtins: Rc<NodeExecutorRegistry>, logger: Rc<dyn Logger>) -> StepCalls {
        let calls = StepCalls(Rc::new(Inner {
            host: host.clone(),
            builtins,
            booted: RefCell::default(),
            steps: RefCell::default(),
            last: Cell::default(),
        }));
        for (method, changes, serve) in CALLS {
            let inner = Rc::downgrade(&calls.0);
            host.on_call(
                method,
                Rc::new(move |call| {
                    let ctx = running(&inner, &call.params);
                    let inner = inner.clone();
                    Box::pin(async move { answer(method, changes, serve, inner, ctx?, call).await })
                }),
            );
        }
        let inner = Rc::downgrade(&calls.0);
        host.on_notify("log", Rc::new(move |line| log(&inner, &*logger, line)));
        calls
    }

    /// The registries the daemon started with, which the host has too. A step of a run that has others is
    /// sent with their contents.
    pub fn booted(
        &self,
        agents: &Rc<AgentRegistry>,
        workflows: &Rc<WorkflowRegistry>,
        templates: &Rc<TemplateRegistry>,
    ) {
        self.0.booted.replace(Some(Booted {
            agents: Rc::downgrade(agents),
            workflows: Rc::downgrade(workflows),
            templates: Rc::downgrade(templates),
        }));
    }

    /// Give `ctx` a number and serve its calls until what is returned is dropped.
    pub(super) fn begin(&self, ctx: Rc<dyn StepContext>) -> RunningStep {
        let number = self.0.last.get() + 1;
        self.0.last.set(number);
        self.0.steps.borrow_mut().insert(number, ctx.clone());
        RunningStep {
            steps: self.clone(),
            number,
            ctx,
        }
    }
}

/// A step whose executor is running in the plugin host.
pub(super) struct RunningStep {
    steps: StepCalls,
    number: u64,
    ctx: Rc<dyn StepContext>,
}

impl Drop for RunningStep {
    fn drop(&mut self) {
        self.steps.0.steps.borrow_mut().remove(&self.number);
    }
}

impl RunningStep {
    /// `StepView`: the plain parts of the step's context.
    pub fn view(&self) -> Json {
        let ctx = &*self.ctx;
        let mut view = json!({
            "ctx": self.number,
            "nodeId": ctx.node_id(),
            "node": to_value(&**ctx.node()),
            "definition": to_value(&**ctx.definition()),
            "workspace": to_value(ctx.workspace()),
            "step": to_value(&ctx.step()),
        });
        write_state(&mut view, ctx.run());
        if let Some(poll_ms) = ctx.artifact_watch_poll_ms() {
            view["artifactWatchPollMs"] = poll_ms.into();
        }
        if let Some(overrides) = &ctx.run().state.borrow().run.overrides {
            view["overrides"] = to_value(overrides);
        }
        if !self.has_booted_registries() {
            view["registries"] = registries_of(ctx);
        }
        view
    }

    fn has_booted_registries(&self) -> bool {
        let booted = self.steps.0.booted.borrow();
        let Some(booted) = &*booted else { return false };
        let run = self.ctx.run();
        // The run's overrides make `ctx.agents()` a view of its own, so the generation says whose it is.
        let agents = match &*run.generation.borrow() {
            Some(generation) => same(&booted.agents, &generation.agents),
            None => {
                let state = run.state.borrow();
                let roles = state
                    .run
                    .overrides
                    .as_ref()
                    .and_then(|overrides| overrides.roles.as_ref());
                roles.is_some_and(|roles| !roles.is_empty()) || same(&booted.agents, self.ctx.agents())
            }
        };
        agents && same(&booted.workflows, self.ctx.workflows()) && same(&booted.templates, self.ctx.templates())
    }
}

/// The run as it is now. The public view is there when something is withheld from it.
fn write_state(into: &mut Json, run: &RunContext) {
    let state = to_value(&*run.state.borrow());
    let public_state = to_value(&run.public_state());
    if public_state != state {
        into["publicState"] = public_state;
    }
    into["state"] = state;
}

fn same<T>(booted: &Weak<T>, own: &Rc<T>) -> bool {
    std::ptr::eq(booted.as_ptr(), Rc::as_ptr(own))
}

fn registries_of(ctx: &dyn StepContext) -> Json {
    let agents = ctx.agents().list_agents();
    let workflows = ctx.workflows().list();
    json!({
        "agents": agents.iter().map(|agent| to_value(&**agent)).collect::<Vec<_>>(),
        "roles": ctx.agents().list_roles(),
        "workflows": workflows.map(|workflow| to_value(&**workflow)).collect::<Vec<_>>(),
        "templates": ctx.templates().list().map(to_value).collect::<Vec<_>>(),
    })
}

/// The step that `params.ctx` names, while its executor runs.
fn running(inner: &Weak<Inner>, params: &Json) -> Result<Rc<dyn StepContext>> {
    let number = params.get("ctx").and_then(Json::as_u64);
    let ctx = inner.upgrade().zip(number).and_then(|(inner, number)| {
        let steps = inner.steps.borrow();
        steps.get(&number).cloned()
    });
    ctx.ok_or_else(|| {
        let message = "the step is over: its executor has answered, so its context can do nothing more";
        OrreryError::new(ErrorCode::RunState, message)
    })
}

/// A line of a plugin. A step's logger keeps the run's secrets out of it, so the line of a step that is
/// over, whose secrets are no longer known, is not written: only that there was one.
fn log(inner: &Weak<Inner>, logger: &dyn Logger, mut line: Json) {
    let level = line.get("level").and_then(Json::as_str).and_then(LogLevel::parse);
    let level = level.unwrap_or(LogLevel::Info);
    let fields = line.get_mut("fields").map(Json::take).unwrap_or_default();
    let message = line.get("msg").and_then(Json::as_str).unwrap_or_default();
    if line.get("ctx").is_none() {
        return logger.log(level, message, fields);
    }
    match running(inner, &line) {
        Ok(ctx) => ctx.logger().log(level, message, fields),
        Err(_) => logger.warn(
            "a plugin logged a line for a step that is over; it is left out",
            json!({ "level": level.as_str() }),
        ),
    }
}

/// One call for a step that is running.
struct StepCall {
    steps: Rc<Inner>,
    ctx: Rc<dyn StepContext>,
    id: u64,
    params: Json,
    signal: AbortSignal,
    method: &'static str,
}

type Serve = fn(StepCall) -> LocalBoxFuture<'static, Answer>;

/// Each call, and whether it may change the run.
const CALLS: [(&str, bool, Serve); 14] = [
    ("ctx.emit", true, |call| Box::pin(call.emit())),
    ("ctx.evalContext", false, |call| Box::pin(call.eval_context())),
    ("ctx.evaluate", false, |call| Box::pin(call.evaluate())),
    ("ctx.render", false, |call| Box::pin(call.render())),
    // It records what the step read.
    ("ctx.resolveInputs", true, |call| Box::pin(call.resolve_inputs())),
    ("ctx.recordArtifact", true, |call| Box::pin(call.record_artifact())),
    ("ctx.recordBinaryArtifact", true, |call| {
        Box::pin(call.record_binary_artifact())
    }),
    ("ctx.runChild", true, |call| Box::pin(call.run_child())),
    ("ctx.ask", true, |call| Box::pin(call.ask())),
    ("ctx.builtin", true, |call| Box::pin(call.builtin())),
    ("ctx.request", false, |call| Box::pin(call.request())),
    ("ctx.workItem", false, |call| Box::pin(call.work_item())),
    ("ctx.visibleArtifacts", false, |call| Box::pin(call.visible_artifacts())),
    ("ctx.store", false, |call| Box::pin(call.store())),
];

/// `{ value?, step, state?, publicState? }`.
async fn answer(
    method: &'static str,
    changes: bool,
    serve: Serve,
    steps: Weak<Inner>,
    ctx: Rc<dyn StepContext>,
    HostCall { id, params, signal }: HostCall,
) -> Answer {
    // `ctx` was found in it, and its executor keeps it.
    let steps = steps
        .upgrade()
        .ok_or_else(|| OrreryError::new(ErrorCode::Internal, "the daemon is stopping"))?;
    let value = serve(StepCall {
        steps,
        ctx: ctx.clone(),
        id,
        params,
        signal,
        method,
    })
    .await?;
    let mut reply = json!({ "step": to_value(&ctx.step()) });
    if changes {
        write_state(&mut reply, ctx.run());
    }
    if let Some(value) = value {
        reply["value"] = value;
    }
    Ok(Some(reply))
}

/// The options of `ctx.runChild` that are plain.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ChildOptions {
    vars: Option<JsonObject>,
    branch: Option<String>,
    work_item_id: Option<String>,
}

/// As much as recording reads of the `spec` that a plugin gives. The store says whether it is any good.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArtifactNames {
    kind: String,
    name: Option<String>,
    media_type: Option<String>,
}

/// The `extra` of `ctx.recordArtifact` that is plain, and all of `ctx.recordBinaryArtifact`'s.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ArtifactExtra {
    path: Option<String>,
    parents: Option<Vec<String>>,
    agent_session_id: Option<String>,
    agent_id: Option<String>,
}

impl From<ArtifactExtra> for ArtifactProvenanceInput {
    fn from(extra: ArtifactExtra) -> Self {
        ArtifactProvenanceInput {
            path: extra.path,
            parents: extra.parents,
            agent_session_id: extra.agent_session_id,
            agent_id: extra.agent_id,
        }
    }
}

/// The `range` of `readRange`, without its function.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Range {
    after: Option<i64>,
    before: Option<i64>,
    since: Option<i64>,
    limit: Option<i64>,
    types: Option<Vec<String>>,
    usage_updates_only: Option<bool>,
    record_holds: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Query {
    run_id: Option<String>,
    kind: Option<String>,
    name: Option<String>,
}

impl StepCall {
    /// Take one parameter as it is; `null` where the host left it out.
    fn take(&mut self, name: &str) -> Json {
        self.params.get_mut(name).map(Json::take).unwrap_or_default()
    }

    /// Take one parameter as a `T`. One of the wrong shape is the plugin's mistake, and it is told.
    fn read<T: DeserializeOwned>(&mut self, name: &str) -> Result<T> {
        from_value(self.take(name)).map_err(|error| self.wrong(name, &error))
    }

    /// The same for an object that may be left out.
    fn read_or_default<T: DeserializeOwned + Default>(&mut self, name: &str) -> Result<T> {
        Ok(self.read::<Option<T>>(name)?.unwrap_or_default())
    }

    fn wrong(&self, name: &str, why: &dyn std::fmt::Display) -> OrreryError {
        OrreryError::plain(format!("{}: '{name}' is not what it takes: {why}", self.method))
    }

    async fn emit(mut self) -> Answer {
        let mut event = self.take("event");
        let clock = self.ctx.clock();
        // What the store gives it is not there yet, and the schema wants it.
        if let Json::Object(event) = &mut event {
            for (name, value) in [("id", json!("")), ("seq", json!(0)), ("at", json!(clock.iso_now()))] {
                event.insert(name.to_owned(), value);
            }
            event.insert("runId".to_owned(), json!(self.ctx.run().id));
        }
        // What the store says of an event that no reader of the log could read.
        let refused = |_| {
            let message = "sensitive event projection could not be represented safely";
            OrreryError::new(ErrorCode::RunState, message)
        };
        let event = OrreryEvent::parse(&event).map_err(refused)?;
        let draft = EventDraft {
            payload: event.payload,
            execution_payload_ref: event.execution_payload_ref,
            journal: event.journal,
        };
        Ok(Some(to_value(&self.ctx.emit(draft).await?)))
    }

    async fn eval_context(mut self) -> Answer {
        let extra = self.read("extra")?;
        Ok(Some(self.ctx.eval_context(extra).await?.into()))
    }

    async fn evaluate(mut self) -> Answer {
        let (expression, extra): (String, _) = (self.read("expr")?, self.read("extra")?);
        Ok(self.ctx.evaluate(&expression, extra).await?.to_json())
    }

    async fn render(mut self) -> Answer {
        let (body, extra): (String, Option<JsonObject>) = (self.read("body")?, self.read("extra")?);
        let extra = extra.map(|extra| {
            extra
                .iter()
                .map(|(name, value)| (name.as_str().into(), value.into()))
                .collect()
        });
        Ok(Some(self.ctx.render(&body, extra).await?.into()))
    }

    async fn resolve_inputs(mut self) -> Answer {
        let mut refs: Vec<JsonObject> = self.read("refs")?;
        let refs = refs.iter_mut().map(|reference| {
            // The schema's default is the opposite of what the TypeScript does with a missing one.
            reference.entry("required").or_insert(Json::Bool(false));
            ArtifactRef::parse(&Json::Object(std::mem::take(reference)))
        });
        let refs = refs.collect::<Result<Vec<_>, _>>()?;
        let resolved = self.ctx.resolve_inputs(&refs).await?;
        let resolved = resolved
            .iter()
            .map(|found| found.as_ref().map_or(Ok(Json::Null), ResolvedArtifact::to_json));
        Ok(Some(Json::Array(resolved.collect::<Result<_>>()?)))
    }

    fn artifact_spec(&mut self) -> Result<ArtifactSpec> {
        let ArtifactNames { kind, name, media_type } = self.read("spec")?;
        Ok(ArtifactSpec {
            name,
            media_type,
            ..ArtifactSpec::new(kind, String::new())
        })
    }

    async fn record_binary_artifact(mut self) -> Answer {
        let spec = self.artifact_spec()?;
        let Some(media_type) = &spec.media_type else {
            return Err(self.wrong("spec", &"it has no mediaType"));
        };
        let bytes: String = self.read("bytes")?;
        let extra: ArtifactExtra = self.read_or_default("extra")?;
        let bytes = from_base64(&bytes);
        let recorded = self.ctx.record_binary_artifact(&spec, media_type, bytes, extra.into());
        Ok(Some(to_value(&recorded.await?)))
    }

    async fn record_artifact(mut self) -> Answer {
        let spec = self.artifact_spec()?;
        let content: Option<String> = self.read("content")?;
        let mut extra = self.take("extra");
        let json = extra.as_object_mut().and_then(|extra| extra.shift_remove("json"));
        self.params["extra"] = extra;
        let extra: ArtifactExtra = self.read_or_default("extra")?;
        // What the plugin's check threw: the call fails with that, not with a refusal.
        let thrown = Rc::new(RefCell::new(None));
        let checks = self.params.get("check") == Some(&Json::Bool(true));
        let check = checks.then(|| self.check(thrown.clone()));
        let recorded = self
            .ctx
            .record_artifact(
                &spec,
                &content.unwrap_or_default(),
                RecordArtifact {
                    check,
                    json,
                    ..ArtifactProvenanceInput::from(extra).into()
                },
            )
            .await;
        if let Some(thrown) = thrown.take() {
            return Err(thrown);
        }
        Ok(Some(to_value(&recorded?)))
    }

    /// Asks the plugin's own check about the text as it will be stored. The step waits in the middle of
    /// recording, so the daemon's thread waits too.
    fn check(&self, thrown: Rc<RefCell<Option<OrreryError>>>) -> Box<dyn Fn(&str) -> Option<String>> {
        let (host, ctx, call) = (self.steps.host.clone(), self.params["ctx"].clone(), self.id);
        Box::new(move |stored| {
            match host.call_sync("artifact.check", json!({ "ctx": ctx, "call": call, "stored": stored })) {
                Ok(None) => None,
                Ok(Some(refused)) => Some(JsValue::from(refused).to_js_string().to_string()),
                Err(error) => {
                    let message = error.message().to_owned();
                    thrown.replace(Some(error));
                    Some(message)
                }
            }
        })
    }

    async fn run_child(mut self) -> Answer {
        let target = self.take("target");
        let target = match target.get("workflow") {
            Some(Json::String(workflow)) => ChildTarget::Workflow(workflow.clone()),
            Some(_) => return Err(self.wrong("target", &"it names no workflow")),
            None => {
                let inline_id = target.get("inlineId").and_then(Json::as_str);
                let inline_id = inline_id.ok_or_else(|| self.wrong("target", &"it has no inlineId"))?;
                ChildTarget::Inline {
                    graph: Rc::new(WorkflowGraph::parse(&target["graph"])?),
                    inline_id: inline_id.to_owned(),
                }
            }
        };
        let options = &self.params["options"];
        let given = |name: &str| options.get(name).filter(|value| !value.is_null());
        let workspace = given("workspace").map(Workspace::parse).transpose()?;
        let overrides = given("overrides").map(RunOverrides::parse).transpose()?;
        let options: ChildOptions = self.read_or_default("options")?;
        let options = RunChildOptions {
            vars: options.vars,
            branch: options.branch,
            workspace,
            work_item_id: options.work_item_id,
            // Also when the host is gone: nobody waits for the child then.
            signal: Some(self.signal.clone()),
            overrides,
            // JSON has no `undefined`: such a var of a plugin's step is not in the call.
            undefined_vars: Vec::new(),
        };
        Ok(Some(to_value(&self.ctx.run_child(target, options).await?)))
    }

    async fn ask(mut self) -> Answer {
        let query = read_query(self.take("query"), self.signal.clone()).map_err(|error| self.wrong("query", &error))?;
        let answer = self.ctx.human_input().ask(Rc::new(query))?.await;
        Ok(answer.map_err(|error| unanswered(&error))?.map(Json::from))
    }

    async fn builtin(mut self) -> Answer {
        let node_type: String = self.read("type")?;
        let Some(executor) = self.steps.builtins.get(&node_type) else {
            let message = format!("the daemon has no executor of its own for node type '{node_type}'");
            return Err(OrreryError::new(ErrorCode::NotSupported, message));
        };
        let node = self.take("node");
        let own = self.ctx.node();
        let node = if node == to_value(&**own) {
            own.clone()
        } else {
            Rc::new(NodeDef::parse(&node)?)
        };
        let ctx = BuiltinStep {
            signal: AbortSignal::any([self.ctx.signal(), &self.signal]),
            ctx: self.ctx,
            node,
        };
        Ok(Some(write_outcome(executor.execute(Rc::new(ctx)).await?)))
    }

    async fn request(self) -> Answer {
        Ok(self.ctx.run().request().await?.as_ref().map(to_value))
    }

    async fn work_item(self) -> Answer {
        Ok(self.ctx.run().work_item().await?.as_ref().map(to_value))
    }

    async fn visible_artifacts(self) -> Answer {
        let visible = self.ctx.run().visible_artifacts().await?;
        let entries = visible.iter().map(|(name, artifact)| json!([name, to_value(artifact)]));
        Ok(Some(entries.collect()))
    }

    /// Reads of the stores. What a plugin could write would go past the run's lease and its projection.
    async fn store(mut self) -> Answer {
        let (store, method): (String, String) = (self.read("store")?, self.read("method")?);
        let mut args: Vec<Json> = self.read_or_default("args")?;
        args.resize(args.len().max(2), Json::Null);
        let wrong = |error: serde_json::Error| self.wrong("args", &error);
        let mut args = args.into_iter();
        let (first, second) = (args.next().unwrap_or_default(), args.next().unwrap_or_default());
        let id = || {
            first
                .as_str()
                .ok_or_else(|| self.wrong("args", &"the first is not an id"))
        };
        let Stores { events, artifacts, .. } = &**self.ctx.stores();
        Ok(match (store.as_str(), method.as_str()) {
            ("events", "read") => Some(to_value(&events.read(id()?).await?)),
            ("events", "readTypes") => {
                let types: Vec<String> = from_value(second).map_err(wrong)?;
                let types: Vec<_> = types.iter().filter_map(|name| OrreryEventType::parse(name)).collect();
                Some(to_value(&events.read_types(id()?, &types).await?))
            }
            ("events", "readRange") => {
                let range = from_value::<Option<Range>>(second).map_err(wrong)?.unwrap_or_default();
                let range = EventRange {
                    after: range.after,
                    before: range.before,
                    since: range.since,
                    limit: range.limit,
                    types: range.types,
                    usage_updates_only: range.usage_updates_only.unwrap_or_default(),
                    record_holds: range.record_holds,
                    matches: None,
                };
                Some(to_value(&events.read_range(id()?, range).await?))
            }
            ("events", "lastSeq") => events.last_seq(id()?).await?.map(Json::from),
            ("events", "listRuns") => Some(events.list_runs().await?.into()),
            ("artifacts", "get") => artifacts.get(id()?).await?.as_ref().map(to_value),
            ("artifacts", "content") => Some(artifacts.content(id()?).await?.into()),
            ("artifacts", "bytes") => Some(to_base64(&artifacts.bytes(id()?).await?).into()),
            ("artifacts", "list") => {
                let query = from_value::<Option<Query>>(first).map_err(wrong)?.unwrap_or_default();
                let query = ArtifactQuery {
                    run_id: query.run_id,
                    kind: query.kind,
                    name: query.name,
                };
                Some(to_value(&artifacts.list(query).await?))
            }
            _ => {
                let message = format!("a plugin cannot use '{method}' of the store '{store}' with the Rust daemon");
                return Err(OrreryError::new(ErrorCode::NotSupported, message));
            }
        })
    }
}

/// The step of a plugin's executor, for one of the daemon's own that the plugin calls: with the node the
/// plugin gave it, and told to stop when the host is gone, for then nobody takes its outcome.
struct BuiltinStep {
    ctx: Rc<dyn StepContext>,
    node: Rc<NodeDef>,
    signal: AbortSignal,
}

#[async_trait(?Send)]
impl StepContext for BuiltinStep {
    fn node(&self) -> &Rc<NodeDef> {
        &self.node
    }

    fn signal(&self) -> &AbortSignal {
        &self.signal
    }

    fn run(&self) -> &Rc<RunContext> {
        self.ctx.run()
    }

    fn step(&self) -> StepRun {
        self.ctx.step()
    }

    fn step_id(&self) -> &str {
        self.ctx.step_id()
    }

    fn node_id(&self) -> &str {
        self.ctx.node_id()
    }

    fn definition(&self) -> &Arc<WorkflowDefinition> {
        self.ctx.definition()
    }

    fn workspace(&self) -> &Workspace {
        self.ctx.workspace()
    }

    fn logger(&self) -> &Rc<dyn Logger> {
        self.ctx.logger()
    }

    fn clock(&self) -> &Rc<dyn Clock> {
        self.ctx.clock()
    }

    fn artifact_watch_poll_ms(&self) -> Option<i64> {
        self.ctx.artifact_watch_poll_ms()
    }

    fn stores(&self) -> &Rc<Stores> {
        self.ctx.stores()
    }

    fn agents(&self) -> &Rc<AgentRegistry> {
        self.ctx.agents()
    }

    fn templates(&self) -> &Rc<TemplateRegistry> {
        self.ctx.templates()
    }

    fn workflows(&self) -> &Rc<WorkflowRegistry> {
        self.ctx.workflows()
    }

    fn human_input(&self) -> &Rc<dyn HumanInputPort> {
        self.ctx.human_input()
    }

    fn services(&self) -> &Services {
        self.ctx.services()
    }

    async fn emit(&self, event: EventDraft) -> Result<OrreryEvent> {
        self.ctx.emit(event).await
    }

    async fn eval_context(&self, extra: Option<JsonObject>) -> Result<JsonObject> {
        self.ctx.eval_context(extra).await
    }

    async fn evaluate(&self, expression: &str, extra: Option<JsonObject>) -> Result<JsValue> {
        self.ctx.evaluate(expression, extra).await
    }

    async fn render(&self, body: &str, extra: Option<JsObject>) -> Result<String> {
        self.ctx.render(body, extra).await
    }

    async fn resolve_inputs(&self, refs: &[ArtifactRef]) -> Result<Vec<Option<ResolvedArtifact>>> {
        self.ctx.resolve_inputs(refs).await
    }

    async fn record_artifact(&self, spec: &ArtifactSpec, content: &str, extra: RecordArtifact) -> Result<Artifact> {
        self.ctx.record_artifact(spec, content, extra).await
    }

    async fn record_binary_artifact(
        &self,
        spec: &ArtifactSpec,
        media_type: &str,
        bytes: Vec<u8>,
        extra: ArtifactProvenanceInput,
    ) -> Result<Artifact> {
        self.ctx.record_binary_artifact(spec, media_type, bytes, extra).await
    }

    async fn run_child(&self, target: ChildTarget, options: RunChildOptions) -> Result<RunState> {
        self.ctx.run_child(target, options).await
    }

    async fn open_session(&self, selector: &AgentSelector, options: StepSessionOptions) -> Result<StepSession> {
        self.ctx.open_session(selector, options).await
    }

    async fn prepare_fork(&self, from: &str, at: ForkPoint) -> Option<Result<StepFork>> {
        self.ctx.prepare_fork(from, at).await
    }

    fn resolve_subagents(&self, defs: &[AgentNodeSubagents]) -> Option<Result<Vec<OpenSessionSubagent>>> {
        self.ctx.resolve_subagents(defs)
    }
}
