//! What an executor can do while its step runs.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_admission::capabilities::agent_instructions;
use orrery_base::{
    AbortListener, AbortReason, AbortSignal, Clock, ErrorCode, Json, JsonObject, Logger, Promise, Result,
    describe_error, json, spawn,
};
use orrery_core::events::is_terminal;
use orrery_core::expr::{EvalOptions, JsObject, JsValue, evaluate_expression};
use orrery_core::template::{RenderOptions, TemplateRegistry, render_template};
use orrery_js::json::to_value;
use orrery_memory::AdmittedMemoryReader;
use orrery_model::features::feature_enabled;
use orrery_model::{
    AgentNodeSubagents, AgentSelector, Artifact, ArtifactRef, ArtifactSpec, ChildFinished, ChildSpawned, MutationActor,
    NodeDef, OrreryEvent, RISK_MATRIX_CONFIG_SCHEMA, RunState, StepInputs, StepRun, WorkflowDefinition, WorkflowGraph,
    Workspace,
};
use orrery_peers::lifecycle::PeerStepParticipant;
use orrery_run::Services;
use orrery_run::human_input::{HumanInputPort, PausingHumanInput, abortable_human_input};
use orrery_run::live_delivery::LiveDelivery;
use orrery_run::live_sessions::LiveSessionEntry;
use orrery_run::model::{AgentRegistry, EventDraft, OpenSessionSubagent, WorkflowRegistry};
use orrery_run::orchestrator::{ForkPoint, InlineWorkflow, Orchestrator as _, StartRunOptions, StepFork};
use orrery_run::run_context::RunContext;
use orrery_run::step::{
    ArtifactProvenanceInput, ChildTarget, RecordArtifact, ResolvedArtifact, RunChildOptions, StepContext, StepSession,
    StepSessionOptions,
};
use orrery_store::Stores;

use super::Orchestrator;
use super::memory::admitted_memory;
use crate::executors::seams::StepSeams;
use crate::run_media::RunMediaKeeper;
use crate::turn_limit::{StepTurns, counted_session};

/// Whether `parent` stops where it stands, with every run below it: its tree was interrupted, or the process
/// is stopping. Nothing more is written then, and no child is cancelled for it: its agent stays as after a
/// kill.
fn stops_as_a_whole(parent: &RunContext) -> bool {
    parent.halted.get() || parent.interrupted().is_some()
}

/// The cancels of a child run that its step has asked for.
type Closing = Rc<RefCell<Vec<Promise<Result<()>>>>>;

/// Wait until each of them is over, whichever way.
async fn closed(closing: &Closing) {
    let asked = closing.borrow().clone();
    for cancel in asked {
        let _ = cancel.await;
    }
}

/// Have `listener` hear of an abort that came before it, too.
fn heard(signal: &AbortSignal, listener: impl FnOnce(&AbortReason) + 'static) -> Option<AbortListener> {
    match signal.reason() {
        Some(reason) => {
            listener(&reason);
            None
        }
        None => Some(signal.on_abort(listener)),
    }
}

/// One attempt of a step, as its executor sees it.
struct Step {
    engine: Rc<Orchestrator>,
    rc: Rc<RunContext>,
    id: String,
    node_id: String,
    node: Rc<NodeDef>,
    workspace: Workspace,
    signal: AbortSignal,
    logger: Rc<dyn Logger>,
    agents: Rc<AgentRegistry>,
    templates: Rc<TemplateRegistry>,
    workflows: Rc<WorkflowRegistry>,
    human_input: Rc<dyn HumanInputPort>,
    services: Services,
    peer: Option<Rc<PeerStepParticipant>>,
    live: Option<Rc<dyn LiveDelivery>>,
    turns: Option<Rc<StepTurns>>,
}

impl Orchestrator {
    /// The port of its own that a run's questions go to, if they never go to a person. Neither the
    /// configured port nor live input is asked for them.
    pub(super) fn own_human_input(&self, rc: &RunContext) -> Option<Rc<dyn HumanInputPort>> {
        let ports = self.tree_human_input.borrow();
        if !ports.is_empty()
            && let Some(own) = self.run_ancestry(rc).iter().find_map(|run| ports.get(run))
        {
            return Some(own.clone());
        }
        // A trial no experiment is running here, resumed by hand say, still asks nobody: it parks.
        let trial = rc.state.borrow().run.eval_trial.is_some();
        trial.then(|| Rc::new(PausingHumanInput) as _)
    }

    pub(super) async fn step_context(
        &self,
        rc: &Rc<RunContext>,
        step_run_id: &str,
        node: Rc<NodeDef>,
    ) -> Result<Rc<dyn StepContext>> {
        let step = rc.state.borrow().steps[step_run_id].clone();
        let node_id = step.node_id.clone();
        let peer = self.peer_step(rc, step_run_id, &node_id, &node).await?;
        let live = self.live_of(step_run_id, &node_id, &node, peer.is_some());
        let peer_bridge = match peer {
            Some(_) => None,
            None => self.peer_bridge(rc, &node_id, &node).await?,
        };
        let generation = rc.generation.borrow().clone();
        let port = match (self.own_human_input(rc), &generation, self.generation_human_input.get()) {
            (Some(own), ..) => own,
            (None, Some(generation), Some(human_input)) => human_input(generation),
            _ => self.human_input.get(),
        };
        let signal = rc.abort.signal();
        let human_input = abortable_human_input(port, signal.clone());
        let turns = self.step_turns(rc, &step, &human_input);
        let revision = self
            .revision_runtime
            .get()
            .map_or_else(Default::default, |revisions| revisions.for_step(rc, &step));
        let seams = StepSeams {
            declare_revision: revision.declare_revision,
            revision_input: revision.revision_input,
            memory_brief: self.compose_brief(rc, step_run_id, &node_id),
            prompt_gate: self.prompt_gate(rc, step_run_id),
            completion_gate: self.completion_gate(rc, step_run_id),
            peers: peer.as_ref().map(|peer| peer.delivery()),
            peer_bridge,
            live: live.clone(),
            keep_media: self.media_keeper(rc),
            turn_limit: turns.clone(),
        };
        let mut services = Services::default();
        services.insert(Rc::new(self.plan.clone()));
        services.insert(Rc::new(seams));
        let run = rc.clone();
        services.insert(Rc::new(AdmittedMemoryReader(Rc::new(move || admitted_memory(&run)))));
        let (templates, workflows) = generation.map_or_else(
            || (self.templates.clone(), self.workflows.clone()),
            |generation| (generation.templates.clone(), generation.workflows.clone()),
        );
        Ok(Rc::new(Step {
            engine: self.own(),
            rc: rc.clone(),
            id: step_run_id.to_owned(),
            workspace: rc.workspace(),
            logger: rc
                .logger()
                .child(JsonObject::from_iter([("step".to_owned(), json!(node_id))])),
            agents: self.agents_of(rc),
            templates,
            workflows,
            human_input,
            signal,
            node_id,
            node,
            services,
            peer,
            live,
            turns,
        }))
    }

    /// What keeps the pictures and audio this run's agents return (#2536), while `remote-files` is on.
    fn media_keeper(&self, rc: &Rc<RunContext>) -> Option<Rc<RunMediaKeeper>> {
        let store = self.stores.media.clone().filter(|_| feature_enabled("remote-files"))?;
        Some(Rc::new(RunMediaKeeper::new(rc.clone(), store, self.clock.clone())))
    }

    /// Find the child run that an earlier, interrupted attempt of this step spawned for `branch`.
    /// Prior attempts of a node are its contiguous predecessors in `step_order` with descending attempt
    /// numbers; a later visit of the same node through a graph back-edge starts again at attempt 1, so
    /// it never picks up children from an earlier visit. Children already attached to the current
    /// attempt are skipped so one prior child is claimed at most once.
    fn interrupted_child(state: &RunState, step: &StepRun, branch: Option<&str>) -> Option<String> {
        let at = state.step_order.iter().position(|id| *id == step.id)?;
        let mut attempt = step.attempt - 1;
        for id in state.step_order[..at].iter().rev() {
            let previous = state.steps.get(id)?;
            if attempt < 1 || previous.node_id != step.node_id || previous.attempt != attempt {
                break;
            }
            let open = previous.children.iter().rev();
            let mut open =
                open.filter(|link| link.branch.as_deref() == branch && !step.child_run_ids.contains(&link.run_id));
            if let Some(link) = open.next() {
                return Some(link.run_id.clone());
            }
            attempt -= 1;
        }
        None
    }
}

/// The input that picks each secret of a graph's steps, as this run's launch chose it.
fn launch_secret_selection(rc: &RunContext, graph: &WorkflowGraph) -> Vec<(String, Option<Json>)> {
    let steps = agent_instructions(graph);
    let inputs = steps
        .iter()
        .filter_map(|step| step.secret_env)
        .flat_map(|env| env.values());
    inputs.map(|input| (input.clone(), rc.launch_var(input))).collect()
}

impl Step {
    /// The context of expressions and templates: the run's, with this step and its plan's risk matrix.
    async fn context(&self) -> Result<JsonObject> {
        let run = self.rc.state.borrow().run.clone();
        let plan = &self.engine.plan;
        let text = |name: &str| run.vars.get(name).and_then(Json::as_str);
        let selected = text("planId")
            .or_else(|| text("plan"))
            .unwrap_or(&plan.defaults().plan_key);
        let found = match plan.plan_for_run(&run).await? {
            Some(found) => Some(found),
            None => plan.get_plan(selected).await?,
        };
        let risk_matrix = match found {
            Some(found) => to_value(&found.risk_matrix),
            None => RISK_MATRIX_CONFIG_SCHEMA.parse(&to_value(&plan.defaults().risk_matrix))?,
        };
        let extra = JsonObject::from_iter([
            ("step".to_owned(), to_value(&self.step())),
            ("riskMatrix".to_owned(), risk_matrix),
        ]);
        self.rc.eval_context(Some(extra)).await
    }

    /// The run of a child, made unless an interrupted attempt already did, and whether it did.
    async fn child_run(&self, target: ChildTarget, options: &RunChildOptions) -> Result<(String, bool)> {
        let branch = options.branch.as_deref();
        let resumed = {
            let state = self.rc.state.borrow();
            Orchestrator::interrupted_child(&state, &state.steps[&self.id], branch)
        };
        if let Some(child) = resumed {
            return Ok((child, true));
        }
        let run = self.rc.state.borrow().run.clone();
        let (vars, mut undefined_vars) = self.rc.vars_with_hidden();
        let mut vars: JsonObject = vars.into_iter().collect();
        if let Some(own) = &options.vars {
            undefined_vars.retain(|name| !own.contains_key(name));
            vars.extend(own.clone());
        }
        undefined_vars.extend_from_slice(&options.undefined_vars);
        let mut start = StartRunOptions {
            parent_run_id: Some(self.rc.id.clone()),
            parent_step_run_id: Some(self.id.clone()),
            work_item_id: options.work_item_id.clone(),
            request_id: run.request_id.filter(|id| !id.is_empty()),
            overrides: options.overrides.clone().or(run.overrides),
            ..StartRunOptions::default()
        };
        start.workspace = match (&options.workspace, &options.work_item_id) {
            (Some(workspace), _) => Some(workspace.clone()),
            (None, Some(_)) => None,
            (None, None) => Some(self.rc.workspace()),
        };
        match target {
            ChildTarget::Workflow(id) => start.workflow_id = Some(id),
            ChildTarget::Inline { graph, inline_id } => {
                // An inline graph is part of this run's launch (#363): the secrets its steps hand their
                // agents are the ones this run's launch chose, sealed in its record, never whatever the
                // working vars or a loop or branch overlay say by now. A registered child workflow is
                // admitted on its own inputs instead.
                for (name, value) in launch_secret_selection(&self.rc, &graph) {
                    undefined_vars.retain(|undefined| *undefined != name);
                    if value.is_none() {
                        undefined_vars.push(name.clone());
                    }
                    vars.insert(name, value.unwrap_or_default());
                }
                let definition = &self.rc.definition;
                start.inline = Some(InlineWorkflow {
                    graph,
                    id: inline_id,
                    version: Some(definition.version.clone()),
                    // The enclosing workflow's scope (#335). A registered child workflow runs under its
                    // own definition's instead.
                    capabilities: definition.capabilities.clone(),
                });
            }
        }
        start.vars = Some(vars);
        start.undefined_vars = undefined_vars;
        let child = self
            .rc
            .with_ownership(async || self.engine.start_run(start, None).await)
            .await?;
        Ok((child, false))
    }
}

#[async_trait(?Send)]
impl StepContext for Step {
    fn run(&self) -> &Rc<RunContext> {
        &self.rc
    }

    fn step(&self) -> StepRun {
        self.rc.state.borrow().steps[&self.id].clone()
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
        &self.engine.clock
    }

    fn artifact_watch_poll_ms(&self) -> Option<i64> {
        self.engine.artifact_watch_poll_ms
    }

    fn stores(&self) -> &Rc<Stores> {
        &self.engine.stores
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
        self.rc.emit(event).await
    }

    async fn eval_context(&self, extra: Option<JsonObject>) -> Result<JsonObject> {
        let mut context = self.context().await?;
        context.extend(extra.into_iter().flatten());
        Ok(context)
    }

    async fn evaluate(&self, expression: &str, extra: Option<JsonObject>) -> Result<JsValue> {
        let context = JsValue::from(&self.eval_context(extra).await?);
        evaluate_expression(expression, &context, &EvalOptions::default())
    }

    async fn render(&self, body: &str, extra: Option<JsObject>) -> Result<String> {
        let context = self.context().await?;
        let own = context
            .iter()
            .map(|(name, value)| (Rc::from(name.as_str()), JsValue::from(value)));
        let mut context: JsObject = own.collect();
        context.extend(extra.into_iter().flatten());
        let options = RenderOptions {
            partials: Some(&|name| self.templates.partial(name)),
            ..RenderOptions::default()
        };
        render_template(body, &JsValue::Object(Rc::new(context)), &options)
    }

    async fn resolve_inputs(&self, refs: &[ArtifactRef]) -> Result<Vec<Option<ResolvedArtifact>>> {
        let resolved = self.engine.resolved_inputs(&self.rc, refs).await?;
        // Record what the step actually read: `step.started` was appended before the executor ran, so
        // the ids are only known here (see the `step.inputs` event).
        let known = self.step().input_artifact_ids;
        let mut fresh: Vec<String> = Vec::new();
        for read in resolved.iter().flatten() {
            let id = &read.artifact.id;
            if !known.contains(id) && !fresh.contains(id) {
                fresh.push(id.clone());
            }
        }
        if !fresh.is_empty() {
            let read = StepInputs {
                step_run_id: self.id.clone(),
                artifact_ids: fresh,
            };
            self.rc.emit(read).await?;
        }
        Ok(resolved)
    }

    async fn record_artifact(&self, spec: &ArtifactSpec, content: &str, extra: RecordArtifact) -> Result<Artifact> {
        self.engine
            .recorded_artifact(&self.rc, (&self.id, &self.node_id), spec, content, extra)
            .await
    }

    async fn record_binary_artifact(
        &self,
        spec: &ArtifactSpec,
        media_type: &str,
        bytes: Vec<u8>,
        extra: ArtifactProvenanceInput,
    ) -> Result<Artifact> {
        let step = (self.id.as_str(), self.node_id.as_str());
        self.engine
            .recorded_binary_artifact(&self.rc, step, spec, media_type, bytes, extra)
            .await
    }

    async fn run_child(&self, target: ChildTarget, options: RunChildOptions) -> Result<RunState> {
        let (engine, rc) = (&self.engine, &self.rc);
        // A re-attempted (resumed) container step re-attaches to the children its interrupted attempt
        // already spawned for this branch: finished ones are reused as-is, unfinished ones are resumed
        // from their own logs. Only branches never started get a new run.
        let (child_id, resumed) = self.child_run(target, &options).await?;
        let branch = options.branch.clone().filter(|branch| !branch.is_empty());
        if resumed {
            let mut line = json!({ "step": self.node_id, "child": child_id });
            if let Some(branch) = &branch {
                line["branch"] = json!(branch);
            }
            rc.logger().info("child re-attached", line);
        }
        let mut spawned = ChildSpawned::new(self.id.clone(), child_id.clone());
        spawned.branch = branch;
        spawned.work_item_id = options.work_item_id.clone().filter(|id| !id.is_empty());
        spawned.resumed = resumed.then_some(true);
        rc.emit(spawned).await?;
        let closing: Closing = Rc::default();
        let end = {
            let (engine, parent) = (engine.clone(), rc.clone());
            let (child, closing) = (child_id.clone(), closing.clone());
            move |reason: String, actor: Option<MutationActor>| {
                if stops_as_a_whole(&parent) {
                    return;
                }
                let closed = engine.cancelling(&child, Some(reason), actor, None);
                closing.borrow_mut().push(closed.clone());
                let (parent, child) = (parent.clone(), child.clone());
                spawn(async move {
                    if let Err(error) = closed.await {
                        // Driven by another process, or this one is stopping: the child is not ours to close.
                        let line = json!({ "child": child, "error": describe_error(&error) });
                        parent.logger().warn("could not cancel a child run", line);
                    }
                });
            }
        };
        let with_parent = {
            let (end, parent) = (end.clone(), rc.clone());
            move |_: &AbortReason| {
                let actor = parent.cancel_actor.borrow().clone();
                end("parent cancelled".to_owned(), actor);
            }
        };
        // The caller may also cancel this one child on its own (e.g. a fail-fast parallel abandoning
        // the siblings of a branch that already decided the join).
        let alone = move |reason: &AbortReason| {
            let reason = match reason {
                AbortReason::Text(text) => text.to_string(),
                _ => "cancelled by parent step".to_owned(),
            };
            end(reason, None);
        };
        // Either may have been aborted while the child was being created (#2665).
        let with_parent = heard(&self.signal, with_parent);
        let alone = options.signal.as_ref().and_then(|own| heard(own, alone));
        let finished = async {
            closed(&closing).await;
            if let Err(error) = engine.run(&child_id).await {
                // A cancel from here may hold the lease of a child that had not attached yet, to close it.
                // That is this step's own doing, not another interpreter.
                if closing.borrow().is_empty() || !error.is(ErrorCode::RunLeased) {
                    return Err(error);
                }
                closed(&closing).await;
                if !is_terminal(&engine.execution_state(&child_id).await?) {
                    return Err(error);
                }
            }
            if let Some(inputs) = engine.stores.execution.get_inputs(&child_id).await? {
                rc.inherit_sensitivity(&inputs).await?;
            }
            let result = engine.execution_state(&child_id).await?;
            let mut finished = ChildFinished::new(self.id.clone(), child_id.clone(), result.run.status);
            finished.outcome = result.run.outcome;
            rc.emit(finished).await?;
            Ok(result)
        };
        let finished = finished.await;
        drop((with_parent, alone));
        finished
    }

    async fn open_session(&self, selector: &AgentSelector, options: StepSessionOptions) -> Result<StepSession> {
        let opened = self.engine.open_session(&self.rc, &self.id, selector, options).await?;
        let StepSession { session, release } = opened;
        // The step's participant registers (or moves to the next generation) once its session opened and
        // the delivery mode can be read from what it serves (#373).
        if let Some(peer) = &self.peer
            && let Err(error) = peer.opened(session.clone(), session.agent_id()).await
        {
            release().await?;
            return Err(error);
        }
        // Steerable while this step holds it (#1144); a pooled session is held by one step at a time.
        let rc = self.rc.clone();
        let hold = self.engine.live_sessions.hold(LiveSessionEntry {
            run_id: self.rc.id.clone(),
            step_run_id: self.id.clone(),
            session: session.clone(),
            emit: Rc::new(move |event| {
                let rc = rc.clone();
                Box::pin(async move { rc.emit(event).await })
            }),
            // A person's words reach the step only through its live delivery (#1888), when it has an
            // operator one; a collaboration step's peer delivery stays the peers' (#1890).
            live: self.live.clone().filter(|_| self.peer.is_none()),
        });
        let peer = self.peer.clone();
        // The participant's presence counts this step's turns on it while they run (#2254).
        let shown = peer
            .as_ref()
            .map_or_else(|| session.clone(), |peer| peer.tracked(session.clone()));
        // A limited run's every prompt is counted (#2443), whichever executor sends it.
        let shown = match &self.turns {
            Some(turns) => counted_session(shown, turns.clone()),
            None => shown,
        };
        Ok(StepSession {
            session: shown,
            release: Box::new(move || {
                Box::pin(async move {
                    // A live control begun under this step, and the put-back of what it changed, finish
                    // before the session can reach another step (Cal on PR 1639).
                    hold.end().await;
                    // Its turns are no longer this step's: a shim call now finds no live turn (#1855).
                    if let Some(peer) = &peer {
                        peer.session_released(&session);
                    }
                    release().await
                })
            }),
        })
    }

    async fn prepare_fork(&self, from: &str, at: ForkPoint) -> Option<Result<StepFork>> {
        Some(self.engine.forked(&self.rc, &self.id, from, at).await)
    }

    fn resolve_subagents(&self, defs: &[AgentNodeSubagents]) -> Option<Result<Vec<OpenSessionSubagent>>> {
        Some(self.engine.resolved_subagents(&self.rc, &self.id, defs))
    }
}
