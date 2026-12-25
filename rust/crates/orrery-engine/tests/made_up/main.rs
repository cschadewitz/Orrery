//! Workflows made up at random (rust/vectors/engine/workflows.mjs), run by the whole engine over stores
//! in memory as the TypeScript engine ran them: every event that each run and each of its children
//! writes. `custom:probe` stands for the steps that do something; a crash is a store that stops
//! answering, after which another orchestrator goes on.

mod agents;
mod relay;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{Clock, FakeClock, Json, JsonObject, OrreryError, Promise, Result, Subscription, json, spawn};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions, SecretUse};
use orrery_core::expr::JsValue;
use orrery_core::features::{OnlyFeatures, only_features};
use orrery_core::template::TemplateRegistry;
use orrery_core::util::hash::{sha256, sha256_bytes};
use orrery_core::workflow::parse_workflow;
use orrery_engine::dry_run::{DryRunRequest, dry_run_report, start_dry_run};
use orrery_engine::executors::builtin_executors;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_engine::turn_limit::TurnLimitState;
use orrery_guards::capability_use::CapabilityUse;
use orrery_js::buffer::from_base64;
use orrery_js::json::{from_value, parse, stringify, to_value};
use orrery_model::recovery::needs_effect_review;
use orrery_model::{
    EffectReviewDecision, MutationActor, OrreryEvent, OrreryEventInput, OrreryEventType, RunState, WorkflowGraph,
};
use orrery_run::human_input::PausingHumanInput;
use orrery_run::model::{AgentRegistry, ArtifactRef, ArtifactSpec, EventDraft, WorkflowRegistry};
use orrery_run::orchestrator::{
    AnswerInput, CheckpointAttemptOptions, Orchestrator as _, OrchestratorControl as _, ReviewOptions, SessionFactory,
    SessionOrigin, StartRunOptions,
};
use orrery_run::step::{
    ArtifactProvenanceInput, ChildTarget, NodeExecutor, RecordArtifact, RunChildOptions, StepContext, StepEffect,
    StepError, StepOutcome,
};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_schema::Parse as _;
use orrery_store::{
    EventFilter, EventJournal, EventListener, EventObservations, EventRange, EventStore, EventSync, ExecutionInputs,
    ExecutionObserver, ExecutionPayloadReference, ExecutionSensitivity, ExecutionStore, InMemoryEventStore,
    InMemoryExecutionStore, ProtectedEventStore, RetrySnapshots, Stores, memory_stores,
};
use orrery_testkit::local;
use orrery_vectors::Answer;
use regex::Regex;
use tokio::sync::Notify;

use crate::agents::{Agents, skills, with_prompts};

/// Opens no session.
struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("this test opens no agent"))
    }
}

/// The cancels that a process has begun.
type Cancels = Rc<RefCell<Vec<Promise<()>>>>;

/// `custom:probe`, with the orchestrator that has it.
#[derive(Default)]
struct Probe {
    orchestrator: RefCell<Weak<Orchestrator>>,
    cancels: Cancels,
}

#[async_trait(?Send)]
impl NodeExecutor for Probe {
    fn node_type(&self) -> &str {
        "custom:probe"
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        let orchestrator = self.orchestrator.borrow().upgrade();
        let orchestrator = orchestrator.expect("the orchestrator that runs the step");
        probe(ctx, orchestrator, &self.cancels).await
    }
}

fn object(value: &Json) -> JsonObject {
    value.as_object().cloned().unwrap_or_default()
}

/// What a probe does: the entry of its `script` for this attempt, or the last.
async fn probe(ctx: Rc<dyn StepContext>, orchestrator: Rc<Orchestrator>, cancels: &Cancels) -> Result<StepOutcome> {
    let node = to_value(&**ctx.node());
    let script = node["script"].as_array().expect("a script");
    let attempt = usize::try_from(ctx.step().attempt).unwrap();
    let actions = script[attempt.min(script.len()) - 1].as_array().expect("actions");
    let mut data = JsonObject::new();
    let mut artifact_ids = Vec::new();
    for action in actions {
        let text = |name: &str| action[name].as_str().expect("a string").to_owned();
        match action["do"].as_str().expect("an action") {
            "vars" => {
                let event = json!({ "type": "vars.set", "payload": { "vars": action["vars"] } });
                ctx.emit(draft(event)).await?;
            }
            "evaluate" => {
                let came = match ctx.evaluate(&text("expr"), None).await? {
                    JsValue::Null | JsValue::Undefined => "undefined".into(),
                    came => came.to_json().unwrap_or_default(),
                };
                data.insert(text("as"), came);
            }
            "render" => {
                data.insert(text("as"), ctx.render(&text("body"), None).await?.into());
            }
            "artifact" => {
                let spec = json!({ "name": action["name"], "kind": action["kind"], "path": "", "required": true });
                let spec: ArtifactSpec = from_value(spec).unwrap();
                let content = text("content");
                let recorded = ctx.record_artifact(&spec, &content, RecordArtifact::default());
                artifact_ids.push(recorded.await?.id);
            }
            "bytes" => {
                let spec = json!({ "name": action["name"], "kind": action["kind"], "path": "", "required": true });
                let spec: ArtifactSpec = from_value(spec).unwrap();
                let origin = ArtifactProvenanceInput {
                    path: action["path"].as_str().map(str::to_owned),
                    ..ArtifactProvenanceInput::default()
                };
                let (media_type, bytes) = (text("mediaType"), from_base64(&text("base64")));
                let recorded = ctx.record_binary_artifact(&spec, &media_type, bytes, origin);
                artifact_ids.push(recorded.await?.id);
            }
            "inputs" => {
                let refs: Vec<ArtifactRef> = from_value(action["refs"].clone()).unwrap();
                let found = ctx.resolve_inputs(&refs).await?;
                let found = found.iter().map(|one| {
                    let Some(one) = one else {
                        return json!("nothing");
                    };
                    let mut shown = vec![json!(one.artifact.name), json!(one.artifact.version)];
                    shown.push(to_value(&one.artifact.data));
                    shown.extend((action["whole"] == json!(true)).then(|| json!(one.content)));
                    Json::Array(shown)
                });
                data.insert(text("as"), found.collect());
            }
            "child" => {
                let target = &action["target"];
                let target = match target["workflow"].as_str() {
                    Some(workflow) => ChildTarget::Workflow(workflow.to_owned()),
                    None => ChildTarget::Inline {
                        graph: Rc::new(WorkflowGraph::parse(&target["graph"]).unwrap()),
                        inline_id: target["inlineId"].as_str().unwrap().to_owned(),
                    },
                };
                let options = RunChildOptions {
                    vars: Some(object(&action["vars"])),
                    branch: action["branch"].as_str().map(str::to_owned),
                    ..RunChildOptions::default()
                };
                let child = to_value(&ctx.run_child(target, options).await?)["run"].take();
                let outcome = child["outcome"].as_str().unwrap_or("none");
                data.insert(text("as"), json!([child["status"], outcome, child["vars"]]));
            }
            "cancel" => {
                let run = ctx.run().state.borrow().run.clone();
                let parent = action["parent"] == json!(true);
                let id = run.parent_run_id.filter(|_| parent).unwrap_or(run.id);
                let orchestrator = orchestrator.clone();
                let cancel = async move {
                    drop(orchestrator.cancel(&id, Some("Enough.".to_owned()), None, None).await);
                };
                let cancel = Promise::start(cancel);
                cancels.borrow_mut().push(cancel);
            }
            "throw" => return Err(OrreryError::plain(text("message"))),
            "pause" => {
                let details = Some(object(&json!({ "data": data })));
                return Ok(StepOutcome::Paused {
                    reason: text("reason"),
                    details,
                });
            }
            "fail" => {
                return Ok(StepOutcome::Failed {
                    error: StepError::new(text("code").as_str(), text("message"), data.into()),
                    retryable: action["retryable"] == json!(true),
                    effect: action["effect"].as_str().map(|effect| match effect {
                        "none" => StepEffect::None,
                        _ => StepEffect::Repeatable,
                    }),
                });
            }
            "finish" => {
                let mut result = object(&action["result"]);
                data.extend(object(&result["data"]));
                result.insert("data".to_owned(), data.into());
                result.insert("artifactIds".to_owned(), json!(artifact_ids));
                return Ok(StepOutcome::completed(from_value(result.into()).unwrap()));
            }
            other => panic!("no action '{other}'"),
        }
    }
    let result = json!({ "artifactIds": artifact_ids, "data": data });
    Ok(StepOutcome::completed(from_value(result).unwrap()))
}

fn draft(mut event: Json) -> EventDraft {
    let more = json!({ "id": "", "seq": 0, "at": "", "runId": "" });
    event.as_object_mut().unwrap().extend(object(&more));
    let event: OrreryEvent = from_value(event).unwrap();
    event.payload.into()
}

/// `value` as a file gives it back: a number that is none is `null` there.
fn text(value: &Json) -> Json {
    parse(&stringify(value)).unwrap()
}

fn written(input: &OrreryEventInput) -> OrreryEventInput {
    from_value(text(&to_value(input))).unwrap()
}

/// The end of a process at its `left`th event: before it is kept, or before the process is told.
#[derive(Clone)]
struct Death {
    left: Rc<Cell<i64>>,
    kept: bool,
    died: Rc<Notify>,
}

/// The events as text, which files hold and these keep in memory, or as a process sees them that dies.
struct Events {
    events: Rc<dyn EventStore>,
    death: Option<Death>,
}

#[async_trait(?Send)]
impl EventStore for Events {
    fn protects(&self) -> bool {
        self.events.protects()
    }

    fn observations(&self) -> Option<&dyn EventObservations> {
        self.events.observations()
    }

    fn event_sync(&self) -> Option<&dyn EventSync> {
        self.events.event_sync()
    }

    fn journal(&self) -> Option<&dyn EventJournal> {
        self.events.journal()
    }

    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        let Some(death) = &self.death else {
            let payload = input.payload.clone();
            let written = self.events.append(written(&input)).await?;
            return Ok(OrreryEvent { payload, ..written });
        };
        let left = death.left.get() - 1;
        death.left.set(left);
        if left > 0 {
            return self.events.append(input).await;
        }
        if left == 0 && death.kept {
            self.events.append(input).await?;
        }
        death.died.notify_one();
        std::future::pending().await
    }

    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.events.read(run_id).await
    }

    async fn read_types(&self, run_id: &str, types: &[OrreryEventType]) -> Result<Vec<OrreryEvent>> {
        self.events.read_types(run_id, types).await
    }

    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
        self.events.read_range(run_id, range).await
    }

    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        self.events.last_seq(run_id).await
    }

    async fn list_runs(&self) -> Result<Vec<String>> {
        self.events.list_runs().await
    }

    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.events.subscribe(listener, filter)
    }
}

/// The private records, kept as text too.
struct Private(Rc<dyn ExecutionStore>);

#[async_trait(?Send)]
impl ExecutionStore for Private {
    fn observer(&self) -> Option<&dyn ExecutionObserver> {
        self.0.observer()
    }

    fn retry_snapshots(&self) -> Option<&dyn RetrySnapshots> {
        self.0.retry_snapshots()
    }

    async fn get_generation(&self, id: &str) -> Result<Option<Json>> {
        self.0.get_generation(id).await
    }

    async fn put_generation(&self, id: &str, snapshot: Json) -> Result<()> {
        self.0.put_generation(id, snapshot).await
    }

    async fn get_inputs(&self, run_id: &str) -> Result<Option<ExecutionInputs>> {
        self.0.get_inputs(run_id).await
    }

    async fn put_inputs(&self, mut inputs: ExecutionInputs) -> Result<()> {
        inputs.vars.values_mut().for_each(|value| *value = text(value));
        self.0.put_inputs(inputs).await
    }

    async fn add_sensitivity(&self, run_id: &str, sensitivity: ExecutionSensitivity) -> Result<()> {
        self.0.add_sensitivity(run_id, sensitivity).await
    }

    async fn get_payload(&self, run_id: &str, r#ref: &str, r#type: &str) -> Result<Json> {
        self.0.get_payload(run_id, r#ref, r#type).await
    }

    async fn get_payloads(&self, references: Vec<ExecutionPayloadReference>) -> Result<Vec<Json>> {
        self.0.get_payloads(references).await
    }

    async fn put_payload(&self, r#ref: &str, input: OrreryEventInput) -> Result<()> {
        self.0.put_payload(r#ref, written(&input)).await
    }
}

/// What a step may name in place of a prompt, some of it in a pack.
const TEMPLATES: [(&str, &str); 5] = [
    ("ask", "Ask about {{ vars.word }}, {{ vars.n }}.\n{{> tail}}"),
    (
        "look",
        "Look at {{#each inputs as input}}{{ input.name }}: {{ input.content }}{{/each}} for {{ run.workflowId }}.",
    ),
    ("tail", "In the end: {{ vars.list }}"),
    ("brisk/ask", "Quick: {{ vars.word }}. {{> tail}}"),
    ("brisk/tail", "Done, {{ step.attempt }}."),
];

/// What outlives the processes, beside their stores.
struct Home {
    workflows: Rc<WorkflowRegistry>,
    templates: Rc<TemplateRegistry>,
    clock: Rc<dyn Clock>,
    agents: Option<Rc<Agents>>,
}

impl Home {
    fn of(input: &Json) -> Self {
        let mut workflows = WorkflowRegistry::default();
        for definition in input["workflows"].as_array().unwrap() {
            workflows.register(parse_workflow(&stringify(definition), "workflow").unwrap());
        }
        let mut templates = TemplateRegistry::default();
        for (id, body) in TEMPLATES {
            templates.register_source(body, Some(id)).unwrap();
        }
        Home {
            workflows: Rc::new(workflows),
            templates: Rc::new(templates),
            clock: Rc::new(FakeClock::new()),
            agents: input.get("turns").map(|turns| Agents::that(turns, input.get("given"))),
        }
    }

    /// Stores that keep the text of what they are given, as files do. The recorder has some that do the same.
    fn stores(&self) -> Stores {
        let mut stores = memory_stores(Some(self.clock.clone()));
        stores.execution = Rc::new(Private(Rc::new(InMemoryExecutionStore::new())));
        let (execution, workflows) = (stores.execution.clone(), stores.workflows.clone());
        let public = Rc::new(Events {
            events: Rc::new(InMemoryEventStore::new(self.clock.clone())),
            death: None,
        });
        stores.events = Rc::new(ProtectedEventStore::new(public, execution, Some(workflows)));
        stores
    }
}

/// An installation, of whose processes one runs at a time.
struct Installation {
    home: Home,
    stores: Stores,
    orchestrator: Rc<Orchestrator>,
    cancels: Cancels,
    /// While there is one that will come.
    death: Option<Death>,
    /// Those that are still to come: each process has one, while there are any.
    crashes: VecDeque<Json>,
    answers: VecDeque<Json>,
    note: Option<String>,
    actor: Option<MutationActor>,
    steps: Vec<Json>,
}

fn shown_capability(of: &CapabilityUse) -> Json {
    match of {
        CapabilityUse::McpServer(of) => json!({
            "kind": "mcpServer",
            "id": of.id,
            "hostId": of.host_id,
            "hostBinding": of.host_binding,
            "definition": of.definition,
            "trustedExecutable": of.trusted_executable,
        }),
        CapabilityUse::Skill(of) => json!({ "kind": "skill", "id": of.id, "digest": of.digest }),
    }
}

fn shown_secret(of: &SecretUse) -> Json {
    json!({
        "secret": of.secret,
        "provider": of.provider,
        "hostId": of.host_id,
        "hostBinding": of.host_binding,
        "agentId": of.agent_id,
    })
}

fn process(home: &Home, stores: Stores) -> (Rc<Orchestrator>, Cancels) {
    let probe = Rc::new(Probe::default());
    let executors = builtin_executors();
    executors.register(probe.clone());
    let clock = home.clock.clone();
    let mut options = OrchestratorOptions::new(
        stores,
        Rc::new(match &home.agents {
            Some(agents) => agents.registry(clock.clone()),
            None => AgentRegistry::new(clock.clone()),
        }),
        home.workflows.clone(),
        home.templates.clone(),
        match &home.agents {
            Some(agents) => agents.clone(),
            None => Rc::new(NoAgents),
        },
    );
    options.artifact_watch_poll_ms = Some(5);
    options.clock = Some(clock);
    options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new("/work")));
    options.human_input = Some(Rc::new(PausingHumanInput));
    options.executors = Some(Rc::new(executors));
    if let Some(agents) = home.agents.clone().filter(|agents| agents.given.is_some()) {
        let asked = agents.clone();
        options.capability_use = Some(Rc::new(move |run_id, uses| {
            let granted = asked.granted("use", &run_id, uses.iter().map(shown_capability).collect());
            Box::pin(async move { granted })
        }));
        options.secret_use = Some(Rc::new(move |run_id, uses| {
            let granted = agents.granted("secret", &run_id, uses.iter().map(shown_secret).collect());
            Box::pin(async move { granted })
        }));
    }
    let orchestrator = Orchestrator::new(options);
    probe.orchestrator.replace(Rc::downgrade(&orchestrator));
    (orchestrator, probe.cancels.clone())
}

fn told(error: &OrreryError) -> Json {
    json!({ "code": error.code().as_str(), "message": error.message() })
}

impl Installation {
    fn new(home: Home, stores: Stores, input: &Json) -> Self {
        let (orchestrator, cancels) = process(&home, stores.clone());
        let list = |values: &Json| values.as_array().unwrap().iter().cloned().collect();
        let crashes = ["crash", "crashAgain"];
        let mut made = Installation {
            home,
            stores,
            orchestrator,
            cancels,
            death: None,
            crashes: crashes.iter().filter_map(|crash| input.get(crash).cloned()).collect(),
            answers: list(&input["answers"]),
            note: input.get("note").map(|note| note.as_str().unwrap().to_owned()),
            actor: input.get("actor").map(|actor| from_value(actor.clone()).unwrap()),
            steps: Vec::new(),
        };
        made.next_process();
        made
    }

    /// The next process, which dies if there is a crash left for it.
    fn next_process(&mut self) {
        let mut own = self.stores.clone();
        self.death = self.crashes.pop_front().map(|crash| {
            let death = Death {
                left: Rc::new(Cell::new(crash["at"].as_i64().unwrap())),
                kept: crash["kept"] == json!(true),
                died: Rc::new(Notify::new()),
            };
            own.events = Rc::new(Events {
                events: self.stores.events.clone(),
                death: Some(death.clone()),
            });
            death
        });
        (self.orchestrator, self.cancels) = process(&self.home, own);
        if let Some(agents) = &self.home.agents {
            let (engine, cancels) = (Rc::downgrade(&self.orchestrator), self.cancels.clone());
            let actor = self.actor.clone();
            agents.cancel_with(move |run_id| {
                let (engine, actor) = (engine.upgrade().unwrap(), actor.clone());
                let cancel = async move {
                    drop(
                        engine
                            .cancel(&run_id, Some("Never mind.".to_owned()), actor, None)
                            .await,
                    );
                };
                cancels.borrow_mut().push(Promise::start(cancel));
            });
        }
    }

    /// One call of the orchestrator, unless its process dies under it.
    async fn call<T: 'static>(
        &mut self,
        name: &str,
        call: impl AsyncFnOnce(Rc<Orchestrator>) -> Result<T> + 'static,
        said: impl FnOnce(&T) -> Json,
    ) -> Option<T> {
        // A task of its own: what a dead process was doing is never dropped, only never heard of again.
        let (answer, cancels) = (call(self.orchestrator.clone()), self.cancels.clone());
        let answer = spawn(async move {
            let answer = answer.await;
            // A run ends before the cancel that ended it has reached the children.
            let cancels = cancels.take();
            for cancel in cancels {
                cancel.await;
            }
            answer
        });
        let ended = match self.death.clone() {
            None => Some(answer.await.unwrap()),
            Some(death) => tokio::select! {
                biased;
                ended = answer => Some(ended.unwrap()),
                () = death.died.notified() => None,
            },
        };
        let (said, value) = match ended {
            None => {
                // What a dead process held is free once its leases have run out.
                self.stores.leases = self.home.stores().leases;
                self.next_process();
                ("died".into(), None)
            }
            Some(Ok(value)) => (said(&value), Some(value)),
            Some(Err(error)) => (told(&error), None),
        };
        self.steps.push(json!([name, said]));
        value
    }

    async fn start(&mut self, input: &Json) -> Option<String> {
        let options = StartRunOptions {
            workflow_id: Some("main".to_owned()),
            vars: Some(object(&input["vars"])),
            overrides: input.get("overrides").map(|given| from_value(given.clone()).unwrap()),
            actor: self.actor.clone(),
            turn_limit: input.get("limit").map(|limit| from_value(limit.clone()).unwrap()),
            ..StartRunOptions::default()
        };
        let start = async move |engine: Rc<Orchestrator>| engine.start_run(options, None).await;
        self.call("start", start, |_| "done".into()).await
    }

    async fn run(&mut self, run_id: &str) {
        let id = run_id.to_owned();
        self.call("run", async move |engine| engine.run(&id).await, status)
            .await;
    }

    async fn resume(&mut self, run_id: &str) {
        let id = run_id.to_owned();
        self.call("resume", async move |engine| engine.resume(&id).await, status)
            .await;
    }

    async fn answer(&mut self, request_id: &str, answer: String) {
        let answer = AnswerInput {
            request_id: request_id.to_owned(),
            answer,
            note: self.note.clone(),
            actor: self.actor.clone(),
            ..AnswerInput::default()
        };
        let give = async move |engine: Rc<Orchestrator>| engine.answer(answer).await;
        self.call("answer", give, |_| "done".into()).await;
    }

    async fn review(&mut self, run_id: &str, step_id: &str) {
        let (run_id, step_id) = (run_id.to_owned(), step_id.to_owned());
        let options = ReviewOptions {
            note: Some("It did nothing.".to_owned()),
            ..ReviewOptions::default()
        };
        let review = async move |engine: Rc<Orchestrator>| {
            let decision = EffectReviewDecision::RunAgain;
            engine.review_effect(&run_id, &step_id, decision, options).await
        };
        self.call("review", review, status).await;
    }

    /// The run and its descendants, each in the order its parent started it.
    async fn family(&self, run_id: &str) -> Vec<String> {
        let mut found = vec![run_id.to_owned()];
        for event in self.stores.events.read(run_id).await.unwrap() {
            let event = to_value(&event);
            if event["type"] == json!("child.spawned") && event["payload"].get("resumed").is_none() {
                let child = event["payload"]["childRunId"].as_str().unwrap();
                found.extend(Box::pin(self.family(child)).await);
            }
        }
        found
    }

    /// What each of them wrote.
    async fn story(&self, run_id: &str) -> Vec<Vec<Json>> {
        let mut runs = Vec::new();
        for id in self.family(run_id).await {
            let events = self.stores.events.read(&id).await.unwrap();
            let events = events.iter().map(to_value);
            let events = events.map(|event| json!({ "type": event["type"], "payload": event["payload"] }));
            runs.push(events.collect());
        }
        runs
    }

    /// What the run and each of its descendants has left of its turns.
    async fn limits(&self, run_id: &str) -> Vec<Json> {
        let mut limits = Vec::new();
        for id in self.family(run_id).await {
            let state = self.orchestrator.turn_limit_state(&id).await.unwrap();
            limits.push(state.map_or(Json::Null, |state| {
                let TurnLimitState {
                    max,
                    allowed,
                    used,
                    stopped,
                } = state;
                json!({ "max": max, "allowed": allowed, "used": used, "stopped": stopped })
            }));
        }
        limits
    }

    /// What the store has for each artifact of a story, by its hash.
    async fn bodies(&self, runs: &[Vec<Json>]) -> Vec<String> {
        let mut hashes = Vec::new();
        for event in runs.iter().flatten() {
            if event["type"] == json!("artifact.recorded") {
                let id = event["payload"]["artifact"]["id"].as_str().unwrap();
                hashes.push(sha256_bytes(&self.stores.artifacts.bytes(id).await.unwrap()));
            }
        }
        hashes
    }

    /// Start again from a step of the run, or from the latest that will do.
    async fn recover(&mut self, run_id: &str, checkpoint: Option<String>) -> Option<String> {
        let options = CheckpointAttemptOptions {
            run_id: run_id.to_owned(),
            checkpoint,
            actor: self.actor.clone(),
            ..CheckpointAttemptOptions::default()
        };
        let recover = async move |engine: Rc<Orchestrator>| engine.start_checkpoint_attempt(options).await;
        self.call("recover", recover, |_| "done".into()).await
    }
}

fn status(state: &RunState) -> Json {
    to_value(&state.run.status)
}

/// A limit on the agent turns of a run is for who has turned both of these on.
fn features_of(input: &Json) -> Option<OnlyFeatures> {
    let limited = input.get("limit").is_some();
    limited.then(|| only_features(&["one-off-workflows", "coordinator"]))
}

async fn play(input: Json) -> Json {
    let _on = features_of(&input);
    let home = Home::of(&input);
    let stores = home.stores();
    let mut here = Installation::new(home, stores, &input);
    let started = here.start(&input).await;
    let run_id = match started {
        Some(id) => Some(id),
        None => here.stores.events.list_runs().await.unwrap().into_iter().next(),
    };
    let (mut runs, mut limits) = (Vec::new(), Vec::new());
    if let Some(run_id) = run_id {
        if let Some(agents) = &here.home.agents {
            agents.main.replace(run_id.clone());
        }
        go_on(&mut here, &run_id).await;
        runs = here.story(&run_id).await;
        limits = here.limits(&run_id).await;
        if let Some(from) = input.get("recover") {
            let state = here.orchestrator.get_state(&run_id).await.unwrap();
            let at = from.as_u64().and_then(|at| usize::try_from(at).ok());
            let checkpoint = at.and_then(|at| state.step_order.get(at).cloned());
            if let Some(again) = here.recover(&run_id, checkpoint).await {
                go_on(&mut here, &again).await;
                runs.extend(here.story(&again).await);
                limits.extend(here.limits(&again).await);
            }
        }
    }
    let mut all = json!({ "steps": here.steps, "runs": runs });
    if let Some(agents) = &here.home.agents {
        let bodies = here.bodies(&runs).await;
        let heard = agents.heard.borrow();
        runs.iter_mut().for_each(|events| with_prompts(events, &heard));
        all = json!({ "steps": here.steps, "runs": runs, "heard": *heard });
        if input["bodies"] == json!(true) {
            all["bodies"] = json!(bodies);
        }
        if input.get("limit").is_some() {
            all["limits"] = json!(limits);
        }
    }
    all
}

/// A dry run of the first workflow: its events, what is reported of it, and the prompts its agents would have got.
async fn rehearse(input: Json) -> Json {
    let home = Home::of(&input);
    let stores = home.stores();
    let mut here = Installation::new(home, stores, &input);
    let dry = &input["dry"];
    let refused = dry["refused"] == json!(true);
    let request = DryRunRequest {
        vars: Some(object(&input["vars"])),
        fixtures: dry.get("fixtures").map(|given| from_value(given.clone()).unwrap()),
        draft_revision: dry["draftRevision"].as_i64(),
        overrides: input.get("overrides").map(|given| from_value(given.clone()).unwrap()),
        actor: here.actor.clone(),
        max_steps: dry["maxSteps"].as_i64(),
        before_drive: Some(Rc::new(move |_| {
            let owned = if refused {
                Err(OrreryError::plain("Nobody owns it."))
            } else {
                Ok(())
            };
            Box::pin(async move { owned })
        })),
        ..DryRunRequest::new(parse_workflow(&stringify(&input["workflows"][0]), "workflow").unwrap())
    };
    let start = async move |engine: Rc<Orchestrator>| start_dry_run(engine, request).await;
    let handle = here.call("start", start, |_| "done".into()).await;
    if let Some(done) = handle.as_ref().map(|handle| handle.done.clone()) {
        here.call("run", async move |_| done.await, status).await;
    }
    let run_id = match &handle {
        Some(handle) => Some(handle.run_id.clone()),
        None => here.stores.events.list_runs().await.unwrap().into_iter().next(),
    };
    let heard = here.home.agents.as_ref().unwrap().heard.borrow().clone();
    let mut all = json!({ "steps": here.steps, "runs": [], "heard": heard });
    let prompts = handle.map(|handle| to_value(&handle.simulated_prompts()));
    // Which of the prompts a step had, in place of its hash: they hold ids.
    let texts = prompts
        .iter()
        .flat_map(|prompts| prompts["prompts"].as_array().unwrap());
    let hashes: Vec<String> = texts.map(|prompt| sha256(prompt["text"].as_str().unwrap())).collect();
    if let Some(run_id) = run_id {
        all["report"] = to_value(&dry_run_report(&*here.orchestrator, &run_id).await.unwrap());
        let mut runs = here.story(&run_id).await;
        for event in runs.iter_mut().flatten() {
            let Some(hash) = event.pointer_mut("/payload/result/data/promptHash") else {
                continue;
            };
            let at = hashes.iter().position(|of| Some(of.as_str()) == hash.as_str());
            *hash = at.map_or(json!(-1), |at| json!(at));
        }
        all["runs"] = json!(runs);
    }
    if let Some(prompts) = prompts {
        all["prompts"] = prompts;
    }
    all
}

/// Drive the run to its end: answer what it asks while there are answers, review what is in doubt, resume.
async fn go_on(here: &mut Installation, run_id: &str) {
    here.run(run_id).await;
    for _ in 0..12 {
        let state = here.orchestrator.get_state(run_id).await.unwrap();
        if ["completed", "failed", "cancelled"].contains(&status(&state).as_str().unwrap()) {
            break;
        }
        let asked = here.orchestrator.pending_inputs(None, None).await.unwrap();
        if let Some(asked) = asked.first()
            && let Some(answer) = here.answers.pop_front()
        {
            let answer = match (answer.as_u64(), asked.options.len()) {
                (Some(at), count @ 1..) => asked.options[usize::try_from(at).unwrap() % count].id.clone(),
                _ => answer.as_str().map_or_else(|| answer.to_string(), str::to_owned),
            };
            here.answer(&asked.id, answer).await;
        }
        for id in here.family(run_id).await {
            let run = here.orchestrator.get_state(&id).await.unwrap();
            let steps = run.step_order.iter().map(|id| &run.steps[id]);
            for step in steps.filter(|step| needs_effect_review(step)) {
                here.review(&id, &step.id).await;
            }
        }
        here.resume(run_id).await;
    }
}

/// Ids by the order in which they come up, no times, and the keys of every object in order.
fn normal(value: &Json) -> Json {
    fn sorted(value: &Json) -> Json {
        match value {
            Json::Array(items) => items.iter().map(sorted).collect(),
            Json::Object(fields) => {
                let mut fields: Vec<_> = fields.iter().collect();
                fields.sort_by_key(|(name, _)| *name);
                let fields = fields.into_iter().map(|(name, value)| (name.clone(), sorted(value)));
                Json::Object(fields.collect())
            }
            other => other.clone(),
        }
    }
    let time = Regex::new(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?Z").unwrap();
    let length = Regex::new(r#""(durationMs|waitedMs)":\d+"#).unwrap();
    let id = Regex::new(r"\b[a-z]+_[0-9A-HJKMNP-TV-Z]{26}|\b[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}\b").unwrap();
    let text = stringify(&sorted(value)).replace(&skills(), "/skills");
    let text = time.replace_all(&text, "<time>");
    let text = length.replace_all(&text, "\"$1\":0");
    let mut ids: HashMap<String, String> = HashMap::new();
    let text = id.replace_all(&text, |found: &regex::Captures| {
        let number = ids.len();
        let kind = found[0].split_once('_').map_or("id", |(kind, _)| kind);
        ids.entry(found[0].to_owned())
            .or_insert_with(|| format!("{kind}#{number}"))
            .clone()
    });
    // A secret such as 0 or 1 is taken out of the time that every id begins with.
    let cut = Regex::new(r"\b([a-z]+)_[0-9A-HJKMNP-TV-Z]*\[REDACTED\](?:[0-9A-HJKMNP-TV-Z]|\[REDACTED\])*").unwrap();
    parse(&cut.replace_all(&text, "${1}_[REDACTED]")).unwrap()
}

/// Where two stories part: the call, or the run and its event.
fn parting(expected: &Json, actual: &Json) -> Option<String> {
    let none = Vec::new();
    let list = |value: &Json| value.as_array().unwrap_or(&none).clone();
    let part = |place: &str, expected: &Json, actual: &Json| {
        let (expected, actual) = (list(expected), list(actual));
        let at = (0..expected.len().max(actual.len())).find(|&at| expected.get(at) != actual.get(at))?;
        let shown = |events: &[Json]| events.get(at).map_or("nothing".to_owned(), stringify);
        let (expected, actual) = (shown(&expected), shown(&actual));
        Some(format!("{place} {at}\n  TypeScript {expected}\n  Rust       {actual}"))
    };
    // What the agents heard first: an id that is missing there changes the number of all that follow.
    if let Some(parted) = part("heard", &expected["heard"], &actual["heard"]) {
        return Some(parted);
    }
    let runs = (list(&expected["runs"]), list(&actual["runs"]));
    let parted = (0..runs.0.len().max(runs.1.len())).find_map(|run| {
        let of = |runs: &[Json]| runs.get(run).cloned().unwrap_or_default();
        part(&format!("run {run}, event"), &of(&runs.0), &of(&runs.1))
    });
    let parted = parted.or_else(|| part("call", &expected["steps"], &actual["steps"]));
    parted.or_else(|| {
        let place = ["bodies", "limits", "report", "prompts"].into_iter();
        let place = place.filter(|place| expected.get(place) != actual.get(place)).min()?;
        let shown = |story: &Json| stringify(&story[place]);
        let (expected, actual) = (shown(expected), shown(actual));
        Some(format!("{place}\n  TypeScript {expected}\n  Rust       {actual}"))
    })
}

/// Only on Linux does an agent get a skill, in TypeScript too: elsewhere a story in which one gets it is only played
/// when it was recorded there, which only a Windows machine can tell. All others go the same way on every system.
fn is_of_another_system(expected: &str) -> bool {
    cfg!(not(target_os = "linux"))
        && expected.contains(r#""kind":"skill""#)
        && !(cfg!(windows) && orrery_vectors::recorded_here("engine/workflows"))
}

/// The longest takes two seconds on a machine that does nothing else.
const NEVER_ENDS: Duration = Duration::from_secs(60);

fn compare(recorded: &str) {
    let vectors = orrery_vectors::load(recorded);
    let mut parted = Vec::new();
    for case in vectors.cases() {
        let Answer::Output(expected) = &case.answer else {
            panic!("case {} was not played", case.name)
        };
        if is_of_another_system(expected) {
            continue;
        }
        let input = parse(&case.input).unwrap();
        let played = async move {
            if input.get("dry").is_some() {
                rehearse(input).await
            } else {
                play(input).await
            }
        };
        let played = local(async { tokio::time::timeout(NEVER_ENDS, played).await });
        let differs = match played {
            Ok(played) => parting(&parse(expected).unwrap(), &normal(&played)),
            Err(_) => Some("it never ends".to_owned()),
        };
        parted.extend(differs.map(|differs| format!("--- case {}: {differs}", case.name)));
        if parted.len() > 11 {
            break;
        }
    }
    let (count, all) = (parted.len(), vectors.cases().len());
    assert!(count == 0, "{count} of {all} stories differ\n{}", parted.join("\n"));
}

/// `MADE_UP=<path without .jsonl>` plays others than those that are kept, recorded under another name.
#[test]
fn runs_them_as_the_typescript_engine_does() {
    compare(&std::env::var("MADE_UP").unwrap_or("engine/workflows.run".to_owned()));
}

#[test]
fn runs_those_with_agents_as_the_typescript_engine_does() {
    compare("engine/workflows.agents");
}

#[test]
fn runs_the_rarer_ones_as_the_typescript_engine_does() {
    compare("engine/workflows.wide");
}

#[test]
fn runs_those_that_are_given_more_as_the_typescript_engine_does() {
    compare("engine/workflows.given");
}

#[test]
fn runs_those_whose_files_are_not_text_as_the_typescript_engine_does() {
    compare("engine/workflows.binary");
}

#[test]
fn runs_those_with_a_limit_on_their_turns_as_the_typescript_engine_does() {
    compare("engine/workflows.limited");
}

#[test]
fn rehearses_them_as_the_typescript_engine_does() {
    compare("engine/workflows.dry");
}
