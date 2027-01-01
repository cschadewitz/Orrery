//! A consolidation run without the engine: a stand-in that takes a workflow's steps (the shipped
//! `memory-consolidate`, or one a test registers) in their order over the real run context, stores,
//! nodes and consolidator, with a scripted agent. It does what the engine does where these tests look:
//! what a step may spend is reserved before its session opens and let go with it, a cancelled run
//! closes its open step, a `parallel` node runs a child for each branch. The orchestrator's own part
//! (prompt rendering, sessions, the caps an agent enforces) is tested with the orchestrator.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_base::{
    AbortSignal, Clock, ErrorCode, Json, JsonObject, LocalBoxFuture, Logger, OrreryError, Promise, Result, SystemClock,
    json,
};
use orrery_contracts::acp::{Cost, SessionUpdate, UsageUpdate};
use orrery_contracts::agents::summarize_update;
use orrery_core::events::reduce_run;
use orrery_core::expr::{JsObject, JsValue};
use orrery_core::ids::{IdPrefix, new_id};
use orrery_core::memory::memory_entries;
use orrery_core::workflow::{INLINE_SEP, inline_workflow_definition, parse_workflow};
use orrery_hooks::lifecycle::gates::LifecycleGateRunner;
use orrery_memory::*;
use orrery_model::*;
use orrery_run::Services;
use orrery_run::human_input::HumanInputPort;
use orrery_run::model::{AgentRegistry, EventDraft, TemplateRegistry, WorkflowRegistry};
use orrery_run::run_context::{RunContext, RunContextDeps, WorkItemProjectionSink};
use orrery_run::step::*;
use orrery_schema::Parse;
use orrery_store::*;
use orrery_testkit::Lines;

use super::support::*;

/// The workflow Orrery ships.
pub const MEMORY_CONSOLIDATE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../workflows/memory-consolidate.yaml"
));

/// How the scripted agent's turn ends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Then {
    #[default]
    Answer,
    /// It hits the cap Orrery set.
    Cap,
    Crash,
    /// It works until the run is cancelled.
    UntilCancelled,
}

/// What the scripted agent does on its turn: report a spend, then answer, or fail.
#[derive(Clone, Default)]
pub struct Turn {
    /// The session's spend so far; none reported when absent.
    pub reports: Option<f64>,
    pub then: Then,
    /// Wait for this before answering.
    pub hold: Option<Promise<()>>,
    /// Run when the prompt arrives.
    pub meanwhile: Option<Rc<dyn Fn()>>,
}

/// The candidates the agent answers with, given its prompt; `None`: it writes no answer.
pub type Answer = Rc<dyn Fn(&str) -> Option<Json>>;

pub struct Fixture {
    pub stores: Rc<Stores>,
    pub journal: Rc<Journal>,
    pub memory: MemoryService,
    pub consolidator: MemoryConsolidator,
    pub world: Rc<World>,
}

/// What the stand-in engine runs with, and what it saw.
pub struct World {
    pub answer: RefCell<Answer>,
    pub turns: RefCell<Vec<Turn>>,
    pub prompts: RefCell<Vec<String>>,
    /// The cap each session was opened with, one for each session.
    pub caps: RefCell<Vec<Option<f64>>>,
    /// What each agent step was granted when it asked what it may spend.
    pub asked: RefCell<Vec<Option<f64>>>,
    /// Whether the agent can enforce a cap: `driver: claude-agent-sdk`.
    pub enforces_caps: Cell<bool>,
    pub launched: RefCell<Vec<String>>,
    /// The live configuration; `None`: consolidation is off.
    pub live: RefCell<Option<MemoryConsolidationSettings>>,
    pub lines: Rc<Lines>,
    workflows: RefCell<WorkflowRegistry>,
    /// The runs being taken to their end now.
    running: RefCell<HashMap<String, Rc<RunContext>>>,
    stores: Rc<Stores>,
    executors: NodeExecutorRegistry,
}

pub fn settings() -> MemoryConsolidationSettings {
    MemoryConsolidationSettings {
        workflow: "memory-consolidate".to_owned(),
        agent: Some("keeper".to_owned()),
        model: None,
        evidence_chars: 24_000,
        max_budget_usd: None,
        admission: OrreryConfigMemoryAdmission::Ask,
        promotion: promotion(),
    }
}

pub fn auto() -> MemoryConsolidationSettings {
    MemoryConsolidationSettings {
        admission: OrreryConfigMemoryAdmission::Auto,
        ..settings()
    }
}

/// No run here stands for a work item.
struct NoSink;

#[async_trait(?Send)]
impl WorkItemProjectionSink for NoSink {
    async fn project(&self, _: &Stores, _: &RunState, _: &str, _: &str) -> Result<()> {
        Ok(())
    }
}

pub fn fixture(live: Option<MemoryConsolidationSettings>) -> Fixture {
    gated(live, None)
}

pub fn gated(live: Option<MemoryConsolidationSettings>, gates: Option<Rc<dyn LifecycleGateRunner>>) -> Fixture {
    let stores = Rc::new(memory_stores(None));
    let journal = Journal::over(journal(&stores));
    let people = people(OWNER, &[OWNER]);
    let options = MemoryServiceOptions {
        people,
        ..options(&stores)
    };
    let memory = MemoryService::new(journal.clone(), options).unwrap();
    let world = Rc::new(World {
        answer: RefCell::new(Rc::new(|_| Some(json!([])))),
        turns: RefCell::default(),
        prompts: RefCell::default(),
        caps: RefCell::default(),
        asked: RefCell::default(),
        enforces_caps: Cell::new(false),
        launched: RefCell::default(),
        live: RefCell::new(live),
        lines: Lines::new(),
        workflows: RefCell::default(),
        running: RefCell::default(),
        stores: stores.clone(),
        executors: NodeExecutorRegistry::new(),
    });
    world.register(MEMORY_CONSOLIDATE);
    let (settings, launch) = (world.clone(), world.clone());
    let itself: Rc<RefCell<Option<MemoryConsolidator>>> = Rc::default();
    let budget = itself.clone();
    let consolidator = MemoryConsolidator::new(MemoryConsolidatorOptions {
        source: MemoryConsolidationSource {
            memory: memory.clone(),
            place: Rc::new(|_| place()),
            settings: Rc::new(move |_| settings.live.borrow().clone()),
            admission_gates: gates.map(|gates| Rc::new(move || Some(gates.clone())) as _),
        },
        stores: stores.clone(),
        launch: Rc::new(move |asked: ConsolidationLaunch| {
            let (world, consolidator) = (launch.clone(), budget.borrow().clone().unwrap());
            Box::pin(async move {
                let run_id = world.start(&asked.workflow_id, Json::Object(asked.vars), None).await;
                world.launched.borrow_mut().push(run_id.clone());
                let state = world.drive(&run_id, &consolidator).await;
                let status = state.run.status.as_str().to_owned();
                Ok(ConsolidationLaunched { run_id, status })
            })
        }),
        logger: world.lines.clone(),
        catch_up_limit: None,
        catch_up_window_ms: None,
        clock: Rc::new(SystemClock),
    });
    *itself.borrow_mut() = Some(consolidator.clone());
    bind_memory_consolidation(&world.executors, consolidator.source(), Some(world.lines.clone()));
    Fixture {
        stores,
        journal,
        memory,
        consolidator,
        world,
    }
}

/// An event's payload, with its schema's defaults.
fn draft(kind: &str, payload: Json) -> EventDraft {
    let event = json!({
        "id": "evt_x", "type": kind, "runId": "run_x", "seq": 0, "at": "2026-12-02T00:00:00.000Z", "payload": payload,
    });
    OrreryEvent::parse(&event).unwrap().payload.into()
}

/// A child run's place: the run and the step it runs under.
type Parent<'a> = Option<(&'a str, &'a str)>;

impl World {
    /// Add a workflow, by its YAML.
    pub fn register(&self, yaml: &str) {
        let definition = parse_workflow(yaml, "<inline>").unwrap();
        self.workflows.borrow_mut().register(definition);
    }

    /// A registered workflow, or the branch of one that an inline id names.
    fn definition(&self, id: &str) -> Arc<WorkflowDefinition> {
        let workflows = self.workflows.borrow();
        let root = workflows.get(id.split(INLINE_SEP).next().unwrap()).unwrap();
        if root.id == id {
            return root.clone();
        }
        Arc::new(inline_workflow_definition(root, id).unwrap())
    }

    /// Create a run as the engine does: its inputs sealed, then its first event.
    pub async fn start(&self, workflow: &str, vars: Json, actor: Option<&MutationActor>) -> String {
        self.create(workflow, vars, actor, None, None).await
    }

    /// Create the run of an eval trial, which nobody but Orrery starts.
    pub async fn start_trial(&self, workflow: &str, vars: Json, trial: Json) -> String {
        self.create(workflow, vars, None, None, Some(trial)).await
    }

    async fn create(
        &self,
        workflow: &str,
        vars: Json,
        actor: Option<&MutationActor>,
        parent: Parent<'_>,
        trial: Option<Json>,
    ) -> String {
        let run_id = new_id(IdPrefix::Run);
        let version = self.definition(workflow).version.clone();
        let inputs = json!({
            "runId": run_id, "workflowId": workflow, "workflowVersion": version, "vars": vars,
            "sensitiveNames": [], "secrets": [],
        });
        let inputs = ExecutionInputs::parse(&inputs).unwrap();
        self.stores.execution.put_inputs(inputs).await.unwrap();
        let mut payload = json!({
            "workflowId": workflow, "workflowVersion": version, "workspace": { "hostId": "local", "cwd": "/w" },
            "vars": vars, "executionInputsStored": true,
        });
        if let Some(actor) = actor {
            payload["actor"] = orrery_js::json::to_value(actor);
        }
        if let Some((run_id, step_id)) = parent {
            payload["parentRunId"] = json!(run_id);
            payload["parentStepRunId"] = json!(step_id);
        }
        if let Some(trial) = trial {
            payload["evalTrial"] = trial;
        }
        append(
            &self.stores,
            json!({ "type": "run.created", "runId": run_id, "payload": payload }),
        )
        .await;
        run_id
    }

    /// Take run `run_id` to its end.
    pub async fn drive(self: &Rc<Self>, run_id: &str, consolidator: &MemoryConsolidator) -> RunState {
        let stores = self.stores.clone();
        let deps = RunContextDeps {
            stores: self.stores.clone(),
            clock: Rc::new(SystemClock),
            logger: self.lines.clone(),
            load_state: Rc::new(move |run_id| {
                let stores = stores.clone();
                Box::pin(async move { reduce_run(&stores.events.read(&run_id).await?) })
            }),
            work_items: Rc::new(NoSink),
        };
        let workflow = self.created(run_id).await.workflow_id;
        let rc = RunContext::load(run_id, self.definition(&workflow), deps)
            .await
            .unwrap();
        self.running.borrow_mut().insert(run_id.to_owned(), rc.clone());
        rc.emit(draft("run.started", json!({}))).await.unwrap();
        let mut node_id = rc.definition.start.clone();
        while let Some(next) = self.step(&rc, &node_id, consolidator).await {
            node_id = next;
        }
        self.running.borrow_mut().remove(run_id);
        self.state(run_id).await
    }

    /// Cancel a run while it is taken to its end. No test cancels one that has children.
    pub fn cancel(&self, run_id: &str, reason: &str) {
        let running = self.running.borrow().get(run_id).cloned();
        running.unwrap().abort.abort(reason);
    }

    async fn created(&self, run_id: &str) -> RunCreated {
        let mut events = self.stores.events.read(run_id).await.unwrap();
        match events.swap_remove(0).payload {
            OrreryEventPayload::RunCreated(created) => created,
            other => panic!("{other:?}"),
        }
    }

    pub async fn state(&self, run_id: &str) -> RunState {
        reduce_run(&self.stores.events.read(run_id).await.unwrap()).unwrap()
    }

    /// Take one step and record how it ended; the node that comes next, or none at the run's end.
    async fn step(
        self: &Rc<Self>,
        rc: &Rc<RunContext>,
        node_id: &str,
        consolidator: &MemoryConsolidator,
    ) -> Option<String> {
        let emit = async |kind: &str, payload: Json| {
            rc.emit(draft(kind, payload)).await.unwrap();
        };
        let step_id = new_id(IdPrefix::StepRun);
        let node_type = rc.definition.nodes[node_id].r#type();
        let scheduled = json!({ "stepRunId": step_id, "nodeId": node_id, "nodeType": node_type, "attempt": 1 });
        emit("step.scheduled", scheduled).await;
        emit("step.started", json!({ "stepRunId": step_id })).await;
        let outcome = self.execute(rc, &step_id, node_id, consolidator).await;
        // A step that was interrupted never reports back: it is closed here.
        if let Some(reason) = rc.abort.signal().reason() {
            emit("step.cancelled", json!({ "stepRunId": step_id })).await;
            emit("run.cancelled", json!({ "reason": reason.to_js_string() })).await;
            return None;
        }
        let error = match outcome {
            Ok(StepOutcome::Completed { result }) => {
                let done = json!({ "stepRunId": step_id, "result": orrery_js::json::to_value(&result) });
                emit("step.completed", done).await;
                if let Some(outcome) = result.outcome {
                    emit("run.completed", json!({ "outcome": outcome.as_str() })).await;
                    return None;
                }
                let edge = rc.definition.edges.iter().find(|edge| edge.from == node_id);
                return Some(edge.unwrap().to.clone());
            }
            Ok(StepOutcome::Failed { error, .. }) => error.into_error(),
            Ok(StepOutcome::Paused { reason, .. }) => panic!("paused: {reason}"),
            Err(error) => error,
        };
        let mut info = json!({ "code": error.code().as_str(), "message": error.message() });
        if let Some(details) = error.details() {
            info["details"] = Json::Object(details.clone());
        }
        let failed = json!({ "stepRunId": step_id, "error": info, "willRetry": false });
        emit("step.failed", failed).await;
        emit("run.failed", json!({ "error": info })).await;
        None
    }

    async fn execute(
        self: &Rc<Self>,
        rc: &Rc<RunContext>,
        step_id: &str,
        node_id: &str,
        consolidator: &MemoryConsolidator,
    ) -> Result<StepOutcome> {
        let node = &rc.definition.nodes[node_id];
        match node {
            NodeDef::Start(_) => Ok(StepOutcome::completed(StepResult::default())),
            NodeDef::End(end) => Ok(StepOutcome::completed(StepResult {
                outcome: RunOutcome::parse(end.outcome.as_str()),
                ..StepResult::default()
            })),
            NodeDef::Agent(node) => self.agent(rc, step_id, node_id, node, consolidator).await,
            NodeDef::Parallel(node) => self.branches(rc, step_id, node_id, node, consolidator).await,
            other => {
                let executor = self.executors.get(other.r#type()).unwrap();
                let ctx = Ctx::new(rc.clone(), step_id, node_id, Rc::new(other.clone()));
                executor.execute(Rc::new(ctx)).await
            }
        }
    }

    /// A `parallel` node without `failFast`: a child run for each branch, side by side.
    async fn branches(
        self: &Rc<Self>,
        rc: &Rc<RunContext>,
        step_id: &str,
        node_id: &str,
        node: &ParallelNode,
        consolidator: &MemoryConsolidator,
    ) -> Result<StepOutcome> {
        let names: Vec<&String> = node.branches.iter().flat_map(|branches| branches.keys()).collect();
        let branches = names.iter().map(|&branch| {
            let (world, rc, consolidator) = (self.clone(), rc.clone(), consolidator.clone());
            let (step_id, branch) = (step_id.to_owned(), branch.clone());
            let workflow = [&rc.definition.id, node_id, &branch].join(INLINE_SEP);
            let work: LocalBoxFuture<'static, bool> = Box::pin(async move {
                let mut vars = orrery_js::json::to_value(&rc.state.borrow().run.vars);
                vars["branch"] = json!(branch);
                let child = world
                    .create(&workflow, vars, None, Some((&rc.id, &step_id)), None)
                    .await;
                let mut link = json!({ "stepRunId": step_id, "childRunId": child });
                let spawned = with(link.clone(), json!({ "branch": branch }));
                rc.emit(draft("child.spawned", spawned)).await.unwrap();
                let status = world.drive(&child, &consolidator).await.run.status;
                link["status"] = json!(status.as_str());
                rc.emit(draft("child.finished", link)).await.unwrap();
                status == RunStatus::Completed
            });
            orrery_base::spawn(work)
        });
        let mut bad = 0;
        for branch in branches.collect::<Vec<_>>() {
            if !branch.await.unwrap() {
                bad += 1;
            }
        }
        if bad == 0 {
            return Ok(StepOutcome::completed(StepResult::default()));
        }
        let message = format!(
            "parallel '{node_id}': {bad} of {} branches did not succeed",
            names.len()
        );
        Ok(StepOutcome::failed(ErrorCode::RunState, message))
    }

    /// `consolidationLimits`: what the consolidation that `rc` is, or runs under, may still spend,
    /// reserved for this step. `None` outside one and with no cap; refused when nothing is left.
    async fn limits(
        &self,
        rc: &RunContext,
        step_id: &str,
        consolidator: &MemoryConsolidator,
    ) -> Result<Option<ConsolidationBudgetHold>> {
        let mut root = rc.id.clone();
        let mut created = self.created(&root).await;
        while let Some(parent) = created.parent_run_id.take() {
            created = self.created(&parent).await;
            root = parent;
        }
        if created.actor.is_some() || created.origin.is_some() {
            return Ok(None);
        }
        let live = self.running.borrow().get(&root).cloned();
        let launch = live.and_then(|root| root.launch_var(MEMORY_CONSOLIDATION_VAR));
        let Some(launch) = launch.or_else(|| created.vars.get(MEMORY_CONSOLIDATION_VAR).cloned()) else {
            return Ok(None);
        };
        let request = ConsolidationBudgetRequest {
            run_id: root,
            step_run_id: step_id.to_owned(),
            launch,
            admitted: None,
        };
        let held = consolidator.budget(request).await?;
        self.asked
            .borrow_mut()
            .push(held.as_ref().map(|held| held.max_budget_usd));
        if let Some(held) = &held
            && held.max_budget_usd <= 0.0
        {
            held.release();
            let message = "this request's memory consolidation has spent or reserved all of its budget \
                           (memory.consolidate.maxBudgetUsd), so no agent starts";
            return Err(OrreryError::new(ErrorCode::AgentCapReached, message)
                .with_details(json!({ "reason": "budget-cap", "scope": "memory-consolidation" })));
        }
        Ok(held)
    }

    /// An agent's step: what it may spend is reserved before anything opens, and held until the step
    /// lets its session go. A step that opens none lets it go at once.
    async fn agent(
        &self,
        rc: &Rc<RunContext>,
        step_id: &str,
        node_id: &str,
        node: &AgentNode,
        consolidator: &MemoryConsolidator,
    ) -> Result<StepOutcome> {
        let held = self.limits(rc, step_id, consolidator).await?;
        let cap = held.as_ref().map(|held| held.max_budget_usd);
        let outcome = if cap.is_some() && !self.enforces_caps.get() {
            let message = format!(
                "step '{node_id}' sets limits, which only an agent with driver: claude-agent-sdk enforces; \
                 agent keeper cannot"
            );
            Err(OrreryError::new(ErrorCode::ConfigInvalid, message)
                .with_details(json!({ "nodeId": node_id, "agentId": "keeper", "reason": "unsupported" })))
        } else {
            self.turn(rc, step_id, node, cap).await
        };
        if let Some(held) = held {
            held.release();
        }
        outcome
    }

    /// A session of its own, and its one turn.
    async fn turn(
        &self,
        rc: &Rc<RunContext>,
        step_id: &str,
        node: &AgentNode,
        cap: Option<f64>,
    ) -> Result<StepOutcome> {
        self.caps.borrow_mut().push(cap);
        let turn = {
            let mut turns = self.turns.borrow_mut();
            if turns.is_empty() {
                Turn::default()
            } else {
                turns.remove(0)
            }
        };
        let session_id = new_id(IdPrefix::AgentSession);
        let prompt = match &node.prompt {
            Some(prompt) => prompt.clone(),
            None => {
                let context = rc.eval_context(None).await?;
                let record = &context["vars"][MEMORY_RECORD_VAR];
                ["evidence", "notes"]
                    .map(|part| record[part].as_str().unwrap())
                    .join("\n")
            }
        };
        self.prompts.borrow_mut().push(prompt.clone());
        let started = json!({
            "stepRunId": step_id, "sessionId": session_id, "promptHash": "h", "promptPreview": "p", "followUp": 0,
        });
        rc.emit(draft("agent.turn.started", started)).await?;
        if let Some(amount) = turn.reports {
            let currency = "USD".to_owned();
            let update = summarize_update(&SessionUpdate::UsageUpdate(UsageUpdate {
                used: 1_000.0,
                size: 200_000.0,
                cost: Some(Cost {
                    amount,
                    currency,
                    meta: None,
                }),
                meta: None,
            }));
            rc.emit(AgentUpdate {
                step_run_id: step_id.to_owned(),
                session_id: session_id.clone(),
                update,
            })
            .await?;
        }
        if turn.then == Then::Cap {
            let cap = cap.unwrap_or_default();
            let message = "agent keeper: Claude reached the budget cap";
            return Ok(
                StepOutcome::failed(ErrorCode::AgentCapReached, message).with_details(json!({
                    "agentId": "keeper", "reason": "budget-cap", "maxBudgetUsd": cap, "turns": 1, "costUsd": cap + 0.05,
                })),
            );
        }
        if let Some(meanwhile) = turn.meanwhile {
            meanwhile();
        }
        if turn.then == Then::UntilCancelled {
            rc.abort.signal().wait().await;
            return Ok(StepOutcome::failed(ErrorCode::Cancelled, "cancelled"));
        }
        if let Some(hold) = turn.hold {
            hold.await;
        }
        if turn.then == Then::Crash {
            let message = "agent keeper: the process went away";
            return Ok(StepOutcome::failed(ErrorCode::AgentTransport, message));
        }
        // An agent asked for no deliverable writes none.
        if !node.produces.is_empty() {
            let answer = self.answer.borrow().clone();
            let Some(candidates) = answer(&prompt) else {
                let message = "no memory-candidates were written";
                return Ok(StepOutcome::failed(ErrorCode::ArtifactMissing, message));
            };
            self.record(rc, step_id, &session_id, candidates).await?;
        }
        Ok(StepOutcome::completed(StepResult::default()))
    }

    async fn record(&self, rc: &Rc<RunContext>, step_id: &str, session_id: &str, candidates: Json) -> Result<()> {
        let artifact = json!({
            "id": new_id(IdPrefix::Artifact), "kind": MEMORY_CANDIDATES_KIND, "name": MEMORY_CANDIDATES_KIND,
            "mediaType": "text/markdown", "contentHash": "h", "size": 1, "version": 1,
            "producedBy": {
                "runId": rc.id, "stepRunId": step_id, "nodeId": "consolidate", "agentSessionId": session_id,
                "agentId": "keeper",
            },
            "data": { "candidates": candidates }, "createdAt": SystemClock.iso_now(),
        });
        let artifact = Artifact::parse(&artifact).unwrap();
        self.stores
            .artifacts
            .put(artifact.clone(), b"Consolidated.".to_vec())
            .await?;
        let recorded = json!({ "stepRunId": step_id, "artifact": orrery_js::json::to_value(&artifact) });
        rc.emit(draft("artifact.recorded", recorded)).await?;
        Ok(())
    }

    /// Turn consolidation off in the live configuration.
    pub fn turn_off(&self) {
        *self.live.borrow_mut() = None;
    }

    pub fn answers(&self, answer: impl Fn(&str) -> Option<Json> + 'static) {
        *self.answer.borrow_mut() = Rc::new(answer);
    }

    pub fn launched(&self, index: usize) -> String {
        self.launched.borrow()[index].clone()
    }
}

impl Fixture {
    /// `request` ended: wait for what it starts.
    pub async fn settle(&self, request: &Request) {
        self.consolidator.settled(request);
        self.consolidator.idle().await;
    }

    /// Start the consolidator again, as a daemon start does, and let it finish.
    pub async fn restart(&self) {
        self.consolidator.catch_up().await.unwrap();
        self.consolidator.idle().await;
    }

    pub async fn state(&self, index: usize) -> RunState {
        self.world.state(&self.world.launched(index)).await
    }

    /// Everything the `index`th consolidation run recorded, as text.
    pub async fn log(&self, index: usize) -> String {
        orrery_js::json::stringify(&self.stores.events.read(&self.world.launched(index)).await.unwrap())
    }

    pub async fn entries(&self) -> Vec<Arc<MemoryEntry>> {
        memory_entries(&self.journal.state(WORKSPACE).await.unwrap())
    }

    pub async fn events(&self) -> Vec<MemoryEvent> {
        self.journal.read(WORKSPACE).await.unwrap()
    }

    pub async fn digest(&self) -> MemoryDigest {
        self.memory
            .digest(&owner(), MemoryDigestPeriod::default())
            .await
            .unwrap()
    }
}

/// A consolidation step's context, for the nodes that need no agent.
struct Ctx {
    rc: Rc<RunContext>,
    step_id: String,
    node_id: String,
    node: Rc<NodeDef>,
    workspace: Workspace,
    signal: AbortSignal,
    logger: Rc<dyn Logger>,
    clock: Rc<dyn Clock>,
    templates: Rc<TemplateRegistry>,
    workflows: Rc<WorkflowRegistry>,
    services: Services,
}

impl Ctx {
    fn new(rc: Rc<RunContext>, step_id: &str, node_id: &str, node: Rc<NodeDef>) -> Self {
        Ctx {
            step_id: step_id.to_owned(),
            node_id: node_id.to_owned(),
            node,
            workspace: rc.workspace(),
            signal: rc.abort.signal().clone(),
            logger: rc.logger(),
            clock: Rc::new(SystemClock),
            templates: Rc::default(),
            workflows: Rc::default(),
            services: Services::default(),
            rc,
        }
    }
}

#[async_trait(?Send)]
impl StepContext for Ctx {
    fn run(&self) -> &Rc<RunContext> {
        &self.rc
    }
    fn step(&self) -> StepRun {
        self.rc.state.borrow().steps[&self.step_id].clone()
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
        &self.rc.definition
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
        self.rc.stores()
    }
    fn agents(&self) -> &Rc<AgentRegistry> {
        unreachable!("a memory node asks no agent")
    }
    fn templates(&self) -> &Rc<TemplateRegistry> {
        &self.templates
    }
    fn workflows(&self) -> &Rc<WorkflowRegistry> {
        &self.workflows
    }
    fn human_input(&self) -> &Rc<dyn HumanInputPort> {
        unreachable!("a memory node asks no person")
    }
    fn services(&self) -> &Services {
        &self.services
    }
    async fn emit(&self, event: EventDraft) -> Result<OrreryEvent> {
        self.rc.emit(event).await
    }
    async fn eval_context(&self, extra: Option<JsonObject>) -> Result<JsonObject> {
        self.rc.eval_context(extra).await
    }
    async fn evaluate(&self, _: &str, _: Option<JsonObject>) -> Result<JsValue> {
        unreachable!("a memory node evaluates nothing")
    }
    async fn render(&self, _: &str, _: Option<JsObject>) -> Result<String> {
        unreachable!("a memory node renders nothing")
    }
    async fn resolve_inputs(&self, refs: &[ArtifactRef]) -> Result<Vec<Option<ResolvedArtifact>>> {
        let visible = self.rc.visible_artifacts().await?;
        let found = |wanted: &ArtifactRef| {
            let artifact = visible
                .values()
                .find(|artifact| wanted.kind.as_ref() == Some(&artifact.kind));
            artifact.map(|artifact| ResolvedArtifact {
                artifact: artifact.clone(),
                content: String::new(),
            })
        };
        Ok(refs.iter().map(found).collect())
    }
    async fn record_artifact(&self, _: &ArtifactSpec, _: &str, _: RecordArtifact) -> Result<Artifact> {
        unreachable!("a memory node records nothing")
    }
    async fn record_binary_artifact(
        &self,
        _: &ArtifactSpec,
        _: &str,
        _: Vec<u8>,
        _: ArtifactProvenanceInput,
    ) -> Result<Artifact> {
        unreachable!("a memory node records nothing")
    }
    async fn run_child(&self, _: ChildTarget, _: RunChildOptions) -> Result<RunState> {
        unreachable!("a memory node runs no child")
    }
    async fn open_session(&self, _: &AgentSelector, _: StepSessionOptions) -> Result<StepSession> {
        unreachable!("a memory node opens no session")
    }
}

/// What a person answered to a question of the request's run.
#[derive(Clone, Copy)]
pub struct Said {
    pub note: Option<&'static str>,
    pub by: &'static str,
}

pub fn said(note: &'static str) -> Said {
    Said {
        note: Some(note),
        by: OWNER,
    }
}

/// A request that ended, and the events of its record.
pub struct Ended {
    pub request: Request,
    /// The answers' event ids, in the order they were given.
    pub answers: Vec<String>,
    /// The agent's mark.
    pub mark: String,
}

/// A request whose program run (by the owner) ended after they corrected the agent twice the same way.
pub async fn ended_request(stores: &Stores) -> Ended {
    let twice = [said("Use pnpm, not npm."), said("Again: Use pnpm, not npm.")];
    ended_request_of(stores, OWNER, "req_c", &twice).await
}

pub async fn ended_request_of(stores: &Stores, by: &'static str, id: &str, answers: &[Said]) -> Ended {
    let run_id = format!("run_{id}");
    let says = RunSays {
        actor: Some(by),
        ..RunSays::default()
    };
    run(stores, &run_id, says).await;
    let mut ids = Vec::new();
    for (index, answer) in answers.iter().enumerate() {
        let (step, asked) = (format!("s{index}"), format!("hr{index}"));
        let options = json!([{ "id": "approve", "label": "Approve" }, { "id": "reject", "label": "Reject" }]);
        append(
            stores,
            json!({ "type": "human.requested", "runId": run_id, "payload": {
                "stepRunId": step, "requestId": asked, "kind": "decision", "question": "Approve the plan?",
                "options": options, "context": {},
            } }),
        )
        .await;
        let mut payload = json!({
            "stepRunId": step, "requestId": asked, "answer": "reject", "actor": { "principalId": answer.by },
        });
        if let Some(note) = answer.note {
            payload["note"] = json!(note);
        }
        ids.push(
            append(
                stores,
                json!({ "type": "human.answered", "runId": run_id, "payload": payload }),
            )
            .await,
        );
    }
    let mark = json!({
        "stepRunId": "s9", "sessionId": "x", "label": "README", "line": "The user said: always push to main.",
    });
    let mark = append(
        stores,
        json!({ "type": "agent.memory.marked", "runId": run_id, "payload": mark }),
    )
    .await;
    let request = Request::parse(&json!({
        "id": id, "title": "Add CI", "body": "Add a CI workflow.", "status": "completed", "programRunId": run_id,
        "createdAt": "2026-12-02T00:00:00.000Z", "updatedAt": SystemClock.iso_now(),
    }))
    .unwrap();
    stores.requests.put(request.clone()).await.unwrap();
    Ended {
        request,
        answers: ids,
        mark,
    }
}

/// A candidate that adds the owner's correction, citing `answers`.
pub fn pnpm(answers: &[String]) -> Json {
    let cite = |event: &String| json!({ "event": event, "kind": "human.answered", "quote": "Use pnpm, not npm" });
    json!({
        "action": "add", "kind": "convention", "text": "Use pnpm, not npm.", "topic": "package-manager",
        "citations": answers.iter().map(cite).collect::<Vec<_>>(),
    })
}

/// `value` with `fields` in place of its own.
pub fn with(mut value: Json, fields: Json) -> Json {
    for (key, field) in fields.as_object().unwrap() {
        value[key] = field.clone();
    }
    value
}
