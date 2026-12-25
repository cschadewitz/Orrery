//! The agent sessions of steps, from packages/engine/src/orchestrator.ts.
//!
//! A step's session is opened for it alone, or, for a `sessionMode: per-run` agent, taken from the
//! run's pool and left there for the run's next step. Every open session counts against the caps on
//! agent processes until its process is confirmed gone.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{ErrorCode, JsonObject, OrreryError, Result, describe_error, finish, json, spawn};
use orrery_contracts::acp::ContentBlock;
use orrery_contracts::agents::{
    AgentHost, AgentSession, ForkSession, HandshakeRecorder, OpenSessionOptions, OpenSessionSubagent, PromptInput,
    PromptOptions, ResolvedAgent, SessionContinuity, SessionContinuityMode, SessionContinuityReason, SessionLayer,
    ToolHooks as _, TurnResult, is_view_of, startup_termination,
};
use orrery_guards::tool_hooks::{ToolHookRouteConfig, tool_hook_coverage, uncovered_tool_call_classes};
use orrery_hooks::hook_telemetry_ingest::{
    AttachAgentReportsOptions, AttachHookTelemetryOptions, HookTelemetryScope, attach_agent_reports,
    attach_hook_telemetry,
};
use orrery_hooks::hooks::HookEnvelopeRedaction;
use orrery_hooks::hooks::tool_gate::HookToolGate;
use orrery_model::{
    AgentDiagnosticsToolOutputs, AgentSelector, AgentSessionOpened, AgentSessionOpenedContinuity,
    AgentSessionOpenedContinuityMode, AgentSessionOpenedContinuityReason, AgentSessionOpenedFork,
    AgentSessionOpenedForkPoint, AgentSpec, AgentSpecClaudeCode, AgentSpecSessionMode, AgentType, AgentUpdate,
    AgentUpdateSummary, EnvValue, HostSpec, SecretRef, StepLimits,
};
use orrery_peers::lifecycle::PeerStepParticipant;
use orrery_peers::refusals::peer_selection_key;
use orrery_run::model::AgentRegistry;
use orrery_run::orchestrator::{CancelledBeforeOpen, ForkPoint, Incoming, SessionOrigin, StepFork, StepForkRecord};
use orrery_run::run_context::RunContext;
use orrery_run::step::{StepSession, StepSessionOptions};

use super::capabilities::{Authorize, Delivered, embedded_context_refusal, skill_blocks};
use super::memory::ConsolidationHold;
use super::pool::{TakenSlot, Tried, is_pool_agent, mark_pool_member, pool_member_agent, pool_member_failure};
use super::session_callbacks::SessionCallbacks;
use super::session_pool::{OwnedSession, PooledSession};
use super::{Orchestrator, ToolHookSessionScope};
use crate::session_model::{apply_model, current_model, selected_model};
use crate::session_slots::SessionSlot;
use crate::turn_limit::{turn_limit_stopped, unsent};

/// The step's view of a session holding catalog capabilities (#337): each prompt asks the use
/// decision again before it is sent, so a step that waited after its session was opened or taken
/// from the pool does not use servers or skills its owner no longer may. A denied pooled session is
/// retired, never handed to another step; the session itself is not changed.
struct CatalogGuard {
    inner: Rc<dyn AgentSession>,
    wanted: Rc<Wanted>,
    authorize: Authorize,
}

#[async_trait(?Send)]
impl SessionLayer for CatalogGuard {
    fn inner(&self) -> &Rc<dyn AgentSession> {
        &self.inner
    }

    async fn prompt(&self, input: PromptInput, options: PromptOptions) -> Result<TurnResult> {
        if let Err(refused) = (self.authorize)().await {
            let why = "catalog capabilities no longer granted";
            self.wanted.retire_pooled(&self.inner, why).await;
            return Err(refused);
        }
        // The check above can take a while, so a stop at the turn limit (#2443) is read again after it.
        let Wanted { engine, rc, .. } = &*self.wanted;
        if let Some(limit) = rc.turn_limit()
            && turn_limit_stopped(&*engine.stores.execution, &limit).await?
        {
            let reason = "stopped at its limit of agent turns";
            engine.stop_tree(&limit.tree_run_id, reason).await;
            return Err(unsent(reason.to_owned()));
        }
        self.inner.prompt(input, options).await
    }
}

/// Every prompt the step sends carries its skills first (#337).
struct WithSkills {
    inner: Rc<dyn AgentSession>,
    blocks: Vec<ContentBlock>,
}

#[async_trait(?Send)]
impl SessionLayer for WithSkills {
    fn inner(&self) -> &Rc<dyn AgentSession> {
        &self.inner
    }

    async fn prompt(&self, input: PromptInput, options: PromptOptions) -> Result<TurnResult> {
        let mut blocks = self.blocks.clone();
        blocks.extend(input.into_blocks());
        self.inner.prompt(PromptInput::Blocks(blocks), options).await
    }
}

/// The session a step asked for, as the run's configuration settles it.
struct Wanted {
    engine: Rc<Orchestrator>,
    rc: Rc<RunContext>,
    step_run_id: String,
    node_id: String,
    registry: Rc<AgentRegistry>,
    agent: Rc<AgentSpec>,
    host: Rc<dyn AgentHost>,
    /// Where the run's pool has this agent's session.
    key: String,
    cwd: String,
    model: Option<String>,
    /// `secret` launch inputs the step hands its agent as environment variables (#363).
    secret_env: Option<IndexMap<String, SecretRef>>,
    /// The step's own caps (#1138), folded into the agent's.
    claude_code: Option<AgentSpecClaudeCode>,
    /// A typed result (#1137): a driver that takes the schema only when the agent starts (the Claude
    /// Agent SDK route) is opened with it, so the step gets a session of its own.
    output_schema: Option<JsonObject>,
    /// See [`PooledSession::shape`].
    shape: String,
    fork: Option<StepFork>,
    subagents: Option<Vec<OpenSessionSubagent>>,
    read_only: bool,
    seat: Option<Rc<PeerStepParticipant>>,
    pooling: bool,
    delivered: Delivered,
}

impl Orchestrator {
    /// Open the step's session. A pool agent's step (#1237) whose open fails on its member before
    /// anything was sent there (the member cannot be reached, refuses the credential or protocol, or
    /// does not have the workflow) tries the pool's next member with room instead; the error names
    /// each member it tried once none is left. A retried step bound to the member it went to never
    /// moves, and every other agent opens once, as before.
    pub(super) async fn open_session(
        &self,
        rc: &Rc<RunContext>,
        step_run_id: &str,
        selector: &AgentSelector,
        options: StepSessionOptions,
    ) -> Result<StepSession> {
        let mut tried = Tried::new();
        loop {
            let opened = self
                .open_session_once(rc, step_run_id, selector, &tried, &options)
                .await;
            let error = match opened {
                Ok(opened) => return Ok(opened),
                Err(error) => error,
            };
            let Some(member) = pool_member_failure(&error, &tried) else {
                return Err(error);
            };
            rc.logger().warn(
                "pool member could not take the step; trying another",
                json!({ "member": member, "error": describe_error(&error) }),
            );
            tried.insert(member, error);
        }
    }

    async fn open_session_once(
        &self,
        rc: &Rc<RunContext>,
        step_run_id: &str,
        selector: &AgentSelector,
        tried: &Tried,
        options: &StepSessionOptions,
    ) -> Result<StepSession> {
        // A memory consolidation's spend cap (#1402) is reserved for this step before anything opens,
        // and held until the step lets its session go: a step that never opened one is released at
        // once, and what a released step spent is in the record from then on.
        let reserved = self.consolidation_limits(rc, step_run_id).await?;
        let Some(ConsolidationHold { limits, release: free }) = reserved else {
            return self
                .open_session_limited(rc, step_run_id, selector, tried, options, None)
                .await;
        };
        let opened = self
            .open_session_limited(rc, step_run_id, selector, tried, options, Some(&limits))
            .await;
        match opened {
            Ok(StepSession { session, release }) => Ok(StepSession {
                session,
                release: Box::new(move || {
                    let released = release();
                    Box::pin(finish(async move {
                        let released = released.await;
                        free();
                        released
                    }))
                }),
            }),
            Err(error) => {
                free();
                Err(error)
            }
        }
    }

    async fn open_session_limited(
        &self,
        rc: &Rc<RunContext>,
        step_run_id: &str,
        selector: &AgentSelector,
        tried: &Tried,
        options: &StepSessionOptions,
        limits: Option<&StepLimits>,
    ) -> Result<StepSession> {
        let wanted = self.wanted_session(rc, step_run_id, selector, options, limits).await?;
        let wanted = Rc::new(wanted);
        match wanted.from_pool().await? {
            Some(pooled) => Ok(pooled),
            None => wanted.open(tried).await,
        }
    }

    async fn wanted_session(
        &self,
        rc: &Rc<RunContext>,
        step_run_id: &str,
        selector: &AgentSelector,
        options: &StepSessionOptions,
        limits: Option<&StepLimits>,
    ) -> Result<Wanted> {
        let fork = options.fork.clone();
        let subagents = options.subagents.clone().filter(|roles| !roles.is_empty());
        let own = rc.workspace();
        let workspace = fork.as_ref().map(|fork| &fork.workspace).or(options.workspace.as_ref());
        let cwd = workspace.unwrap_or(&own).cwd.clone();
        let generation = rc.generation.borrow().clone();
        let registry = generation.map_or_else(|| self.agents.clone(), |generation| generation.agents.clone());
        let overrides = rc.state.borrow().run.overrides.clone();
        let ResolvedAgent { agent, host } = registry.with_overrides(overrides.as_ref()).resolve(selector)?;
        let node_id = rc.state.borrow().steps[step_run_id].node_id.clone();
        // The other daemon would not know the run it starts is a trial (#2465): it would list it as
        // work, and give it that daemon's project memory.
        if rc.state.borrow().run.eval_trial.is_some() && agent.r#type == AgentType::OrreryDaemon {
            let message = format!("step '{node_id}' delegates to another daemon, which an eval trial cannot do");
            return Err(OrreryError::new(ErrorCode::NotSupported, message)
                .with_details(json!({ "nodeId": node_id, "agentId": agent.id })));
        }
        let matching =
            cfg!(target_os = "linux") && matches!(host.spec(), HostSpec::Local(_)) && host.id() == own.host_id;
        if own.root_provisioning.is_some() && !matching {
            let message = "Owned root workspace requires its matching supported local execution host";
            return Err(OrreryError::new(ErrorCode::RunState, message));
        }
        let model = selected_model(overrides.as_ref(), &agent);
        let capabilities = self.step_capabilities(rc, &node_id, &agent)?;
        let secret_env = self.step_secret_env(rc, &node_id, &agent)?;
        // Refused before anything starts for an agent that cannot enforce the step's caps.
        let claude_code = self.step_caps(rc, &node_id, &agent, limits)?;
        let output_schema = self.step_output_schema(rc, &node_id);
        let seat = self
            .peer_steps
            .borrow()
            .get(step_run_id)
            .map(|step| step.participant.clone());
        // "peers:none" for a step that selects no collaboration.
        let collaboration = seat.as_ref().map(|seat| &seat.input.collaboration);
        let shape = format!("{}|{}", capabilities.key, peer_selection_key(collaboration));
        let read_only = options.read_only == Some(true);
        // A step that hands its agent a secret gets a process of its own, opened for that step under
        // the grant and the value as they are now, and closed with it (#363): it neither takes a
        // pooled session nor leaves its own in the pool for the next step. A capped step does too
        // (#1138), so that its budget counts from its own start and ends with it. A fork (#1140) is a
        // session of its own too, in its own checkout, never left in the pool. So is a step whose
        // agent runs roles as subagents (#1141): the roles are the step's own. A code review step's
        // session cannot write (#1176): it is opened for the step alone, so no pooled writable
        // session runs the review, and the read-only one serves no later step. So is a step that runs
        // in a checkout other than the run's (#1852): its own cwd and sandbox. A peer participant's
        // session (#373, #376) is the step's own too: its `orrery-peers` server and any stdio shim
        // token answer for that one participant, so it is never handed to another step, and a pooled
        // one never serves it. The selection is in the shape all the same, so a session opened under
        // one effective collaboration can never pass for another's.
        let pooling = agent.session_mode == AgentSpecSessionMode::PerRun
            && options.workspace.is_none()
            && secret_env.is_none()
            && fork.is_none()
            && output_schema.is_none()
            && claude_code.is_none()
            && subagents.is_none()
            && !read_only
            && seat.is_none();
        // The transcript a fork branches is kept by the agent that ran it, where it ran.
        if let Some(fork) = &fork
            && (fork.agent_id != agent.id || fork.host_id != host.id())
        {
            let message = format!(
                "step {node_id} forks a session of agent {} on host {}, but runs agent {} on host {}",
                fork.agent_id,
                fork.host_id,
                agent.id,
                host.id()
            );
            let details = json!({ "stepRunId": step_run_id });
            return Err(OrreryError::new(ErrorCode::NotSupported, message).with_details(details));
        }
        // Asked at every open, pooled or not: a revoked grant stops the next step (#337).
        let delivered = self.deliver_catalog(rc, &node_id, &agent, &host, &capabilities).await?;
        Ok(Wanted {
            engine: self.own(),
            rc: rc.clone(),
            step_run_id: step_run_id.to_owned(),
            node_id,
            key: format!("{}:{}", rc.id, agent.id),
            registry,
            agent,
            host,
            cwd,
            model,
            secret_env,
            claude_code,
            output_schema,
            shape,
            fork,
            subagents,
            read_only,
            seat,
            pooling,
            delivered,
        })
    }

    fn session_origin(&self, rc: &RunContext) -> SessionOrigin {
        let generation = rc.generation.borrow().clone();
        let snapshot = generation.map(|generation| generation.snapshot.clone());
        let delegated = rc.state.borrow().run.origin.is_some();
        SessionOrigin {
            run_id: rc.id.clone(),
            generation_id: snapshot.as_ref().map(|snapshot| snapshot.id.clone()),
            remotes: snapshot.as_ref().map(|snapshot| snapshot.config.remotes.clone()),
            pool: None,
            check_pick: None,
            review: snapshot.and_then(|snapshot| snapshot.config.review.clone()),
            incoming: delegated.then_some(Incoming::Delegation),
            signal: Some(rc.abort.signal()),
        }
    }

    /// Store what the session's native pre-tool hook reports about each tool call (#1000), when the
    /// agent keeps it. Off by default: with `diagnostics.toolCalls` unset or `off`, or a session with
    /// no spool, or a store without telemetry, nothing is attached and nothing kept.
    fn keep_hook_telemetry(
        &self,
        rc: &Rc<RunContext>,
        agent: &AgentSpec,
        session: &Rc<dyn AgentSession>,
        current: &Rc<RefCell<String>>,
    ) {
        let Some(store) = &self.stores.tool_telemetry else {
            return;
        };
        let diagnostics = agent.diagnostics.as_ref();
        let Some(diagnostics) = diagnostics.filter(|diagnostics| diagnostics.tool_calls == "keep") else {
            return;
        };
        if rc.state.borrow().run.dry_run.is_some() {
            return;
        }
        let step_run_id = current.clone();
        let scope = HookTelemetryScope {
            run_id: rc.id.clone(),
            session_id: session.id().to_owned(),
            agent_id: agent.id.clone(),
            step_run_id: Rc::new(move || Some(step_run_id.borrow().clone())),
            retain_days: diagnostics.retain_days,
        };
        let run = rc.clone();
        let redact = HookEnvelopeRedaction::new(move |value| run.redact_secrets(value));
        if let Some(spool) = session.hook_telemetry() {
            let drained = attach_hook_telemetry(AttachHookTelemetryOptions {
                spool,
                store: store.clone(),
                scope: scope.clone(),
                redact: redact.clone(),
                clock: self.clock.clone(),
                logger: rc.logger(),
                interval_ms: None,
            });
            let session = session.clone();
            spawn(async move {
                session.closed().await;
                drained.end();
            });
        }
        // What the agent reports itself beside its tool calls (#1182): hook runs and file diffs, and on
        // the Claude Agent SDK route its audit trail (#1145).
        let reports = attach_agent_reports(
            &**session,
            AttachAgentReportsOptions {
                store: store.clone(),
                scope,
                redact,
                clock: self.clock.clone(),
                logger: rc.logger(),
                interval_ms: None,
                keep_outputs: diagnostics.tool_outputs == Some(AgentDiagnosticsToolOutputs::Keep),
                buffer: None,
            },
        );
        if let Some(reports) = reports {
            let session = session.clone();
            spawn(async move {
                session.closed().await;
                drop(reports.stop());
            });
        }
    }
}

impl Wanted {
    /// The run's pooled session, when it can serve the step. One that cannot is retired.
    async fn from_pool(self: &Rc<Self>) -> Result<Option<StepSession>> {
        let (engine, logger) = (&self.engine, self.rc.logger());
        let per_run = self.agent.session_mode == AgentSpecSessionMode::PerRun;
        let Some(pooled) = engine.pooled_session(&self.key).filter(|_| per_run) else {
            return Ok(None);
        };
        // A step that gets a process of its own retires an idle pooled one first, so the run's
        // ordinary pool never holds the slot that step needs; a pool still in a turn is retired when
        // that turn lets go, never closed under it (#363).
        // A per-run session carries the MCP servers it was opened with. A step whose scope differs gets
        // its own session rather than a broader or narrower one (#335).
        let retired = if !self.pooling {
            Some("this step gets a session of its own; retiring the pooled one")
        } else if pooled.shape != self.shape {
            Some("pooled session has other capabilities; reopening it")
        } else {
            None
        };
        if let Some(why) = retired {
            logger.info(why, json!({ "agent": self.agent.id }));
            engine.retire_from_pool(&self.step_run_id, &self.key, &pooled).await;
            return Ok(None);
        }
        pooled.current.replace(self.step_run_id.clone());
        // Otherwise the pooled session is already on the run's model, or has no option to drift in.
        if let Some(model) = &self.model
            && let Some(now) = current_model(&*pooled.owned.session)
            && now != *model
            // It drifted (the agent switched model itself): re-apply rather than run a step on a
            // model the run did not select. An agent that refuses gets a fresh session instead.
            && let Err(error) = self.apply_again(&pooled, model, &now).await
        {
            if error.is(ErrorCode::AgentModelNotFound) {
                return Err(error);
            }
            let fields = json!({ "agent": self.agent.id, "model": model });
            logger.warn("pooled session refused the model; reopening it", fields);
            engine.drop_pooled(&self.key);
            pooled.end(self.step_run_id.clone()).await;
            return Ok(None);
        }
        self.view(pooled.lease()).await.map(Some)
    }

    async fn apply_again(&self, pooled: &PooledSession, model: &str, now: &str) -> Result<()> {
        let session = &pooled.owned.session;
        apply_model(&**session, &self.agent, model).await?;
        let mut update = AgentUpdateSummary::new("config_option_update".to_owned());
        update.text = Some(format!("model re-applied: {model} (was {now})"));
        let event = AgentUpdate {
            step_run_id: self.step_run_id.clone(),
            session_id: session.id().to_owned(),
            update,
        };
        self.rc.emit(event).await?;
        Ok(())
    }

    /// Close a pooled session and take it out of the pool, so no later step is handed it. Does
    /// nothing when `session` (or the session a step's view was made from) is not the pooled one.
    async fn retire_pooled(&self, session: &Rc<dyn AgentSession>, why: &str) {
        let Some(pooled) = self.engine.pooled_session(&self.key) else {
            return;
        };
        if !is_view_of(session, &pooled.owned.session) {
            return;
        }
        let message = format!("{why}; retiring the pooled session");
        self.rc.logger().info(&message, json!({ "key": self.key }));
        self.engine.drop_pooled(&self.key);
        pooled.end(self.step_run_id.clone()).await;
    }

    /// The step's view of its session (#337): every prompt it sends carries its skills first, as ACP
    /// `resource` blocks with their text inline. Only an agent that said at `initialize` it accepts
    /// embedded context gets them; any other refuses the step, with no fallback to leaving them out
    /// or pasting them in as plain text. A pooled session is never changed itself, so a later step
    /// with other skills gets only its own.
    async fn view(self: &Rc<Self>, opened: StepSession) -> Result<StepSession> {
        let StepSession { mut session, release } = opened;
        if let Some(authorize) = &self.delivered.authorize {
            session = Rc::new(CatalogGuard {
                inner: session,
                wanted: self.clone(),
                authorize: authorize.clone(),
            });
        }
        let skills = &self.delivered.skills;
        if skills.is_empty() {
            return Ok(StepSession { session, release });
        }
        // ACP startup refuses such an agent before `session/new`; a session factory that does not is
        // refused here, and a pooled session is retired rather than kept for later.
        let accepted = session.prompt_capabilities();
        if !accepted.is_some_and(|accepted| accepted.embedded_context) {
            let _ = release().await;
            let why = "agent does not accept embedded context";
            self.retire_pooled(&session, why).await;
            return Err(embedded_context_refusal(&self.node_id, &self.agent.id, skills));
        }
        let blocks = skill_blocks(skills);
        session = Rc::new(WithSkills { inner: session, blocks });
        Ok(StepSession { session, release })
    }

    /// The owner's `tool.pre` and `permission.request` hooks (#1939), only when any is declared.
    fn tool_hooks(&self, current: &Rc<RefCell<String>>) -> Result<Option<HookToolGate>> {
        let agent = &self.agent;
        let Some(gate_for) = self.engine.tool_hooks.get() else {
            return Ok(None);
        };
        let gate = gate_for(ToolHookSessionScope {
            rc: self.rc.clone(),
            agent: agent.clone(),
            host_id: self.host.spec().id().to_owned(),
            host_type: self.host.spec().r#type(),
            cwd: self.cwd.clone(),
            step: {
                let (rc, current) = (self.rc.clone(), current.clone());
                Rc::new(move || rc.state.borrow().steps[&*current.borrow()].clone())
            },
        })?;
        let Some(gate) = gate.filter(HookToolGate::active) else {
            return Ok(None);
        };
        // A hook with `coverage: required` is admitted only where every class of call is shown to it
        // or proven absent, as this session's configuration says, never by the route's name alone.
        if gate.required_coverage().is_empty() {
            return Ok(Some(gate));
        }
        let delegated = agent.r#type == AgentType::OrreryDaemon;
        let coverage = tool_hook_coverage(&ToolHookRouteConfig {
            driver: agent.driver.map(|driver| driver.as_str()),
            delegated,
            memory_tools: !delegated && self.engine.memory_tools_offered(&self.rc),
            read_only: self.read_only,
        });
        let uncovered = uncovered_tool_call_classes(&coverage);
        if uncovered.is_empty() {
            return Ok(Some(gate));
        }
        let uncovered = Vec::from_iter(uncovered.into_iter().map(|class| class.as_str()));
        let required = gate.required_coverage().iter();
        let named = Vec::from_iter(required.map(|hook| hook.hook_ref.as_str()));
        let message = format!(
            "hook {} has coverage: required (every class of tool call), but on agent {}'s route (driver: {}) these \
             classes of call run without being shown to it: {}; Orrery refuses the session rather than leave a gap \
             (docs/agent-hook-coverage.md). Remove coverage: required to run with the gap.",
            named.join(", "),
            agent.id,
            agent.driver.map_or("acp", |driver| driver.as_str()),
            uncovered.join(", ")
        );
        let details = json!({ "agentId": agent.id, "hooks": named, "uncovered": uncovered });
        Err(OrreryError::new(ErrorCode::NotSupported, message).with_details(details))
    }

    /// Open a session of its own for the step, or the one that the run's next steps will share.
    async fn open(self: &Rc<Self>, tried: &Tried) -> Result<StepSession> {
        let (engine, rc, agent) = (&self.engine, &self.rc, &self.agent);
        let current = Rc::new(RefCell::new(self.step_run_id.clone()));
        let hooks = self.tool_hooks(&current)?;
        let taken = engine
            .take_session_slot(rc, &self.step_run_id, agent, &self.host, self.pooling, tried)
            .await?;
        let slot = &taken.slot;
        // The slot wait can be long: ask again now that the session is about to open.
        if let Some(authorize) = &self.delivered.authorize
            && let Err(refused) = authorize().await
        {
            slot.release();
            return Err(refused);
        }
        // A denial at `session/new`, or a step the agent cannot take, is not the agent's health.
        let denied = Rc::new(Cell::new(false));
        let continuity = Rc::new(Cell::new(None));
        let callbacks = SessionCallbacks::new(engine, rc, agent, &self.host, current.clone(), hooks);
        // Opening a session *is* the ACP handshake, so it is also where agent health comes from: one
        // that returns is a live agent, one that throws is a spawn or handshake that failed. Nothing
        // polls - health only ever reflects work a run asked for (#222).
        let handshake = engine.agents.health.begin(&agent.id);
        let opened = async {
            let mut options = self.open_options(slot, &denied)?;
            let told = continuity.clone();
            options.on_session_continuity = Some(Rc::new(move |state| told.set(Some(state))));
            callbacks.install(&mut options, self.seat.as_deref());
            let factory = engine.session_factory.get();
            factory.open(options, Some(self.origin(&taken))).await
        }
        .await;
        let session = match opened {
            Ok(session) => session,
            Err(error) => return Err(self.open_failed(slot, denied.get(), &handshake, error)),
        };
        callbacks.opened(session.id());
        let owned = OwnedSession::new(rc, &agent.id, session.clone(), slot.clone(), engine.clone());
        // Until the release function or pool takes ownership, every startup failure must close the
        // newly created session, including a failed opened-event append.
        if let Err(error) = self
            .started(&taken, &session, &handshake, continuity.get(), &current)
            .await
        {
            if let Err(cleanup) = owned.close().await {
                let fields = json!({ "sessionId": session.id(), "error": describe_error(&cleanup) });
                rc.logger().warn("agent session startup cleanup failed", fields);
            }
            owned.return_slot();
            return Err(error);
        }
        let held = if self.pooling {
            engine
                .keep_in_pool(&self.key, owned, current, self.shape.clone())
                .lease()
        } else {
            owned.held_by_step(current)
        };
        self.view(held).await
    }

    fn origin(&self, taken: &TakenSlot) -> SessionOrigin {
        let mut origin = self.engine.session_origin(&self.rc);
        // Only a member picked from the pool for this open is asked for the workflow: a bound retry
        // goes back to the run it already admitted, whatever the catalog says now.
        if is_pool_agent(&self.agent) && taken.picked {
            origin.pool.clone_from(&self.agent.pool);
            let (engine, rc) = (self.engine.clone(), self.rc.clone());
            let (agent, slot) = (self.agent.clone(), taken.slot.clone());
            origin.check_pick = Some(Rc::new(move || engine.check_pick(&rc, &agent, &slot)));
        }
        origin
    }

    /// What the session is opened with, but for what it calls back.
    fn open_options(self: &Rc<Self>, slot: &SessionSlot, denied: &Rc<Cell<bool>>) -> Result<OpenSessionOptions> {
        let engine = &self.engine;
        // Only the step's resolved MCP servers reach `session/new` (#335).
        // Secret launch inputs join the agent's env as references, read on its host like any other
        // (#336): the use decision, host binding, redaction and no fallback all apply.
        let mut agent = pool_member_agent((*self.agent).clone(), slot.remote_id())?;
        agent.mcp_servers.clone_from(&self.delivered.mcp_servers);
        if let Some(secret_env) = &self.secret_env {
            agent.env.clone_from(&self.agent.env);
            let secrets = secret_env.iter();
            agent
                .env
                .extend(secrets.map(|(name, secret)| (name.clone(), EnvValue::SecretRef(secret.clone()))));
        }
        if self.claude_code.is_some() {
            agent.claude_code.clone_from(&self.claude_code);
        }
        let mut options = OpenSessionOptions::new(self.host.clone(), agent, self.cwd.clone());
        options.output_schema.clone_from(&self.output_schema);
        // An agent that cannot take the step's skills is refused right after `initialize`, before
        // `session/new` configures its servers (#337).
        if !self.delivered.skills.is_empty() {
            let (own, denied) = (self.clone(), denied.clone());
            options.require_embedded_context = Some(Rc::new(move || {
                denied.set(true);
                embedded_context_refusal(&own.node_id, &own.agent.id, &own.delivered.skills)
            }));
        }
        // And again immediately before ACP hands the agent its servers (#337).
        if let Some(authorize) = &self.delivered.authorize {
            let (authorize, denied) = (authorize.clone(), denied.clone());
            options.authorize_capability_delivery = Some(Rc::new(move || {
                let (asked, denied) = (authorize(), denied.clone());
                Box::pin(async move { asked.await.inspect_err(|_| denied.set(true)) })
            }));
        }
        options.read_only = self.read_only;
        // In-turn steering (#1854): only for a node that opted in, so only its session pays for it
        // (the Claude Agent SDK route then takes no prewarmed spare).
        options.live_steer = self.seat.as_ref().is_some_and(|seat| seat.input.collaboration.steer);
        options.fork = self
            .fork
            .as_ref()
            .and_then(|fork| fork.open.as_ref())
            .map(|open| ForkSession {
                session_id: open.session_id.clone(),
                at: open.at.clone(),
                source_cwd: open.source_cwd.clone(),
                source_additional_directories: open.source_additional_directories.clone(),
            });
        options.subagents.clone_from(&self.subagents);
        options.logger = Some(self.rc.logger());
        options.clock = Some(engine.clock.clone());
        // Secret references are read on the session's own host, at this open, every time (#336).
        options.secrets = Some((*self.registry.secrets()).clone());
        Ok(options)
    }

    /// The error of an open that failed, once its slot is seen to.
    fn open_failed(
        &self,
        slot: &SessionSlot,
        denied: bool,
        handshake: &HandshakeRecorder,
        error: OrreryError,
    ) -> OrreryError {
        // Neither a refusal at delivery nor a run cancelled before the agent was opened is a failed
        // handshake.
        if !denied && error.attached::<CancelledBeforeOpen>().is_none() {
            handshake.failed(&error);
        }
        // A failed open whose process was spawned carries that process's exit; its bounded cleanup may
        // have given up before observing it, so the slot waits for the exit too. An exit that cannot
        // be observed at all (the handle's promise rejects) is not evidence the process is gone: the
        // slot stays held and is reported as unconfirmed.
        if let Some(exited) = startup_termination(&error) {
            // Teardown has begun: a retry of this step in the same run must wait for this slot, not
            // count it as a per-run session the run holds for good.
            slot.closing();
            let (engine, rc, slot) = (self.engine.clone(), self.rc.clone(), slot.clone());
            let agent_id = self.agent.id.clone();
            spawn(async move {
                match exited.await {
                    Ok(()) => slot.release(),
                    Err(error) => engine.unconfirmed_teardown(&rc, &slot, &agent_id, None, &error),
                }
            });
        } else {
            slot.release();
        }
        if is_pool_agent(&self.agent) {
            mark_pool_member(error, slot.remote_id())
        } else {
            error
        }
    }

    /// What an open session needs before a step has it.
    async fn started(
        &self,
        taken: &TakenSlot,
        session: &Rc<dyn AgentSession>,
        handshake: &HandshakeRecorder,
        continuity: Option<SessionContinuity>,
        current: &Rc<RefCell<String>>,
    ) -> Result<()> {
        let (engine, rc, agent) = (&self.engine, &self.rc, &self.agent);
        // A factory that does not take `fork` would have opened a session without the shared history:
        // that is not the fork this step asked for (#1140).
        if let Some(open) = self.fork.as_ref().and_then(|fork| fork.open.as_ref())
            && session
                .forked_from()
                .is_none_or(|from| from.session_id != open.session_id)
        {
            let message = format!(
                "agent {} opened a session that is not the fork step {} asked for",
                agent.id, self.node_id
            );
            let details = json!({ "stepRunId": self.step_run_id });
            return Err(OrreryError::new(ErrorCode::AgentProtocol, message).with_details(details));
        }
        handshake.ok();
        // A member picked from its pool may have begun draining while the session opened (#1237):
        // close it and let `open_session` pick another, before anything is sent there.
        if is_pool_agent(agent) && taken.picked {
            engine
                .check_pick(rc, agent, &taken.slot)
                .map_err(|error| mark_pool_member(error, taken.slot.remote_id()))?;
        }
        // The run's model goes on before any turn does; a model nobody offers fails the step here.
        if let Some(model) = &self.model {
            apply_model(&**session, agent, model).await?;
        }
        let mut opened = AgentSessionOpened::new(
            self.step_run_id.clone(),
            session.id().to_owned(),
            agent.id.clone(),
            self.host.id().to_owned(),
            self.cwd.clone(),
        );
        opened.model = self.model.clone().or_else(|| current_model(&**session));
        // A session that can be forked says its own id, which a later fork names (#1140).
        opened.acp_session_id = session.forkable().then(|| session.acp_session_id().to_owned());
        opened.fork = self.fork.as_ref().map(|fork| fork_record(&fork.record));
        opened.continuity = continuity.map(continuity_record);
        opened.own_memory = session.own_memory().cloned();
        rc.emit(opened).await?;
        engine.keep_hook_telemetry(rc, agent, session, current);
        engine.session_opened.emit(&super::AgentSessionOpened {
            run_id: rc.id.clone(),
            agent_id: agent.id.clone(),
            session: session.clone(),
        });
        Ok(())
    }
}

fn fork_record(record: &StepForkRecord) -> AgentSessionOpenedFork {
    AgentSessionOpenedFork {
        from_step_run_id: record.from_step_run_id.clone(),
        from_session_id: record.from_session_id.clone(),
        at: record.at.clone(),
        point: Some(match record.point {
            ForkPoint::Start => AgentSessionOpenedForkPoint::Start,
            ForkPoint::End => AgentSessionOpenedForkPoint::End,
        }),
        empty: record.empty,
    }
}

fn continuity_record(state: SessionContinuity) -> AgentSessionOpenedContinuity {
    AgentSessionOpenedContinuity {
        mode: match state.mode {
            SessionContinuityMode::Fresh => AgentSessionOpenedContinuityMode::Fresh,
            SessionContinuityMode::Loaded => AgentSessionOpenedContinuityMode::Loaded,
        },
        reason: match state.reason {
            SessionContinuityReason::New => AgentSessionOpenedContinuityReason::New,
            SessionContinuityReason::LoadSupported => AgentSessionOpenedContinuityReason::LoadSupported,
            SessionContinuityReason::LoadUnsupported => AgentSessionOpenedContinuityReason::LoadUnsupported,
            SessionContinuityReason::LoadFailed => AgentSessionOpenedContinuityReason::LoadFailed,
        },
    }
}
