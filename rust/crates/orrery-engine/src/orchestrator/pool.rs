//! What an agent session has to wait for: the caps on open sessions.

use std::cell::Cell;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{ErrorCode, JsonObject, OrreryError, Result, describe_error, json};
use orrery_contracts::agents::AgentHost;
use orrery_model::features::feature_enabled;
use orrery_model::{AgentSpec, DAEMON_AGENT_TYPE, RemotePoolSpec, StepWaiting};
use orrery_plan::ScheduleOptions;
use orrery_run::run_context::RunContext;
use serde_json::Value;

use super::{Orchestrator, given};
use crate::executors::agent_step::first_attempt_of;
use crate::pool_draining::pool_draining_members;
use crate::session_slots::{ConfiguredSessionLimits, SessionSlot, SessionSlotCaps, SessionSlotRequest, SlotPool};

impl Orchestrator {
    fn session_slot_wait_ms(&self) -> Option<i64> {
        match self.generations.get() {
            Some(generations) => {
                let limits = &generations.current().snapshot.config.limits;
                limits.as_ref().and_then(|limits| limits.agent_slot_wait_ms)
            }
            None => self.agent_slot_wait_ms,
        }
    }

    fn daemon_session_cap(&self) -> Option<i64> {
        match self.generations.get() {
            Some(generations) => {
                let limits = &generations.current().snapshot.config.limits;
                limits.as_ref().and_then(|limits| limits.max_agent_sessions)
            }
            None => self.max_agent_sessions,
        }
    }

    pub(super) fn configured_session_limits(&self) -> ConfiguredSessionLimits {
        let registry = match self.generations.get() {
            Some(generations) => generations.current().agents.clone(),
            None => self.agents.clone(),
        };
        let agents = registry.list_agents().into_iter();
        let hosts = registry.list_hosts().into_iter();
        ConfiguredSessionLimits {
            max_agent_sessions: self.daemon_session_cap(),
            agent_slot_wait_ms: self.session_slot_wait_ms(),
            agents: agents
                .filter_map(|agent| Some((agent.id.clone(), agent.max_sessions?)))
                .collect(),
            hosts: hosts
                .filter_map(|host| Some((host.id().to_owned(), host.spec().max_sessions()?)))
                .collect(),
        }
    }
}

/// Pool members a step already found unusable (#1237), by `remotes[]` id, and why.
pub(super) type Tried = IndexMap<String, OrreryError>;

/// The slot a session is opened in.
#[derive(Clone)]
pub(super) struct TakenSlot {
    pub slot: SessionSlot,
    /// The slot's remote was picked from its pool for this open: `poolPicks.has(slot)`.
    pub picked: bool,
}

/// Where a pool agent's session may go.
enum PoolTarget {
    /// A delegation an earlier attempt already sent goes back to this member, and only there.
    Member(String),
    Pool(SlotPool),
}

impl Orchestrator {
    /// Take a session slot for this step (#873), waiting when a configured cap is full. Waiting
    /// is a `step.waiting` on `agent-slot` whose detail names the cap and its use; once the slot
    /// is ours the step goes back to waiting on its agent turn. Cancelling the run while the
    /// step waits leaves the queue without ever having held a slot.
    ///
    /// `pinned`: the session will be pooled for the run, so its slot is held until the run ends.
    /// `tried`: the pool members this step already found unusable (#1237), and why.
    ///
    /// A free slot is taken before the first await.
    pub(super) async fn take_session_slot(
        &self,
        rc: &Rc<RunContext>,
        step_run_id: &str,
        agent: &AgentSpec,
        host: &Rc<dyn AgentHost>,
        pinned: bool,
        tried: &Tried,
    ) -> Result<TakenSlot> {
        let (pool, remote_id) = match self.delegated_pool(rc, step_run_id, agent, tried)? {
            Some(PoolTarget::Pool(pool)) => (Some(pool), delegated_remote(agent)),
            // A retried pool step bound to its member is an ordinary request for that one remote.
            Some(PoolTarget::Member(member)) => (None, Some(member)),
            None => (None, delegated_remote(agent)),
        };
        let picked = pool.is_some();
        let caps = {
            let (engine, agent, host, remote_id) = (self.own(), agent.clone(), host.clone(), remote_id.clone());
            move || engine.session_slot_caps(&agent, &host, remote_id.as_deref(), picked)
        };
        let mut request = SessionSlotRequest::new(agent.id.as_str(), host.id(), caps);
        request.remote_id = remote_id;
        request.pool = pool;
        request.signal = Some(rc.abort.signal());
        request.runs = self.run_ancestry(rc);
        request.deadline_ms = self.session_slot_wait_ms();
        // Pinned by the session's effective lifetime: a per-run agent's step that gets a process
        // of its own (#363) holds its slot only for that step.
        request.pinned_to = pinned.then(|| rc.id.clone());
        if let Some(slot) = self.session_slots.try_acquire(&request) {
            return unless_cancelled(rc, slot, picked);
        }
        let waited = Rc::new(Cell::new(false));
        // The plan priority only orders the queue: without one the step waits by age.
        request.priority = self.plan_priority(rc).await.unwrap_or_default();
        request.on_wait = Some({
            let (rc, step_run_id, waited) = (rc.clone(), step_run_id.to_owned(), waited.clone());
            Rc::new(move |detail| {
                waited.set(true);
                let mut waiting = StepWaiting::new(step_run_id.clone(), "agent-slot".to_owned());
                waiting.detail = Some(detail);
                let rc = rc.clone();
                Box::pin(async move {
                    let _ = rc.emit(waiting).await;
                    Ok(())
                })
            })
        });
        let slot = self.session_slots.acquire(request).await?;
        if waited.get() {
            let waiting = StepWaiting::new(step_run_id.to_owned(), "agent-turn".to_owned());
            let _ = rc.emit(waiting).await;
        }
        // A cancel that lands after the queue granted the slot but before the open must not spawn:
        // this is the last await before `openSession` calls the factory.
        unless_cancelled(rc, slot, picked)
    }

    /// The caps this open is subject to. They are read from the *current* configuration, so an
    /// operator who raises or lowers a cap changes the next open in every run, including runs
    /// pinned to an older generation; the run's own specs answer only for an agent or host the
    /// current configuration no longer has.
    fn session_slot_caps(
        &self,
        agent: &AgentSpec,
        host: &Rc<dyn AgentHost>,
        remote_id: Option<&str>,
        pool: bool,
    ) -> SessionSlotCaps {
        let registry = match self.generations.get() {
            Some(generations) => generations.current().agents.clone(),
            None => self.agents.clone(),
        };
        let current_agent = registry
            .list_agents()
            .into_iter()
            .find(|current| current.id == agent.id);
        let current_host = registry.host(host.id()).ok();
        let remote_cap = self.remote_session_cap.clone();
        // The remote is the one this open will actually go to: the run's own agent spec names it,
        // and the slot is counted under it. Only its cap is re-read, never which remote it is.
        SessionSlotCaps {
            daemon: self.daemon_session_cap(),
            agent: current_agent.as_deref().unwrap_or(agent).max_sessions,
            host: current_host.as_ref().unwrap_or(host).spec().max_sessions(),
            remote: remote_id.and_then(|id| remote_cap.as_ref()?(id)),
            pool_member: if pool { remote_cap } else { None },
        }
    }

    /// The pool a pool agent's session goes to (#1237, experimental flag `tailnet-hosts`), with the
    /// members it may take, else `None`. The members are those of the configuration generation
    /// the run is bound to. A delegation an earlier attempt already sent goes back to the member
    /// it went to, and only there: that is [`PoolTarget::Member`], waited for like a `profile:` remote.
    ///
    /// A draining member (`pools[].draining`, see `pool_draining`) is offered no new step, but a
    /// bound step still goes back to it. When every member left is draining, the step is refused
    /// here, before any slot or session.
    fn delegated_pool(
        &self,
        rc: &Rc<RunContext>,
        step_run_id: &str,
        agent: &AgentSpec,
        tried: &Tried,
    ) -> Result<Option<PoolTarget>> {
        let Some(id) = pool_of(agent) else { return Ok(None) };
        if !feature_enabled("tailnet-hosts") {
            return Err(refused(
                format!(
                    "Agent {} delegates to pool {id}, and pools are not turned on here (#1237). Nothing was sent. \
                     Turn on the experimental tailnet-hosts feature (experimental: {{ tailnet-hosts: true }}, then \
                     restart the daemon), or point the agent at one remote with profile: instead.",
                    agent.id
                ),
                "pool-not-dispatched",
                id,
            ));
        }
        let generation = rc.generation.borrow().clone();
        let generation = generation.or_else(|| Some(self.generations.get()?.current()));
        let configured = |pools: &[RemotePoolSpec]| {
            let pool = pools.iter().find(|pool| pool.id == id)?;
            Some(pool.remotes.clone())
        };
        let remotes = match generation {
            Some(generation) => configured(&generation.snapshot.config.pools),
            None => configured(&self.configured_pools()),
        };
        let Some(remotes) = remotes else {
            let message = format!("no pools[] entry has id {id}. Nothing was sent.");
            return Err(refused(message, "profile-invalid", id));
        };
        let bound = match &self.delegated_member {
            Some(member) => {
                let first = {
                    let state = rc.state.borrow();
                    first_attempt_of(&state, &state.steps[step_run_id])
                };
                member(&rc.id, &first)?
            }
            None => None,
        };
        if let Some(bound) = bound {
            // A bound step never moves: its member's failure is the step's.
            return match tried.get(&bound) {
                Some(failed) => Err(failed.clone()),
                None => Ok(Some(PoolTarget::Member(bound))),
            };
        }
        let draining = self.pool_draining(rc, id);
        if remotes.iter().all(|member| draining.contains(member)) {
            return Err(refused(
                format!(
                    "every member of pool {id} is draining ({}), so it takes no new steps. Nothing was sent. \
                     Add a member, or take one out of pools[].draining.",
                    remotes.join(", ")
                ),
                "pool-draining",
                id,
            ));
        }
        let left = Vec::from_iter(remotes.into_iter().filter(|member| !tried.contains_key(member)));
        if left.iter().all(|member| draining.contains(member)) {
            return Err(pool_exhausted(id, &left, tried));
        }
        let draining = {
            let (engine, rc, id) = (self.own(), rc.clone(), id.to_owned());
            Rc::new(move || engine.pool_draining(&rc, &id))
        };
        Ok(Some(PoolTarget::Pool(SlotPool {
            id: id.to_owned(),
            remotes: left,
            draining: Some(draining),
        })))
    }

    /// `remotePools?.() ?? []`: the pools of a daemon with no configuration generations.
    fn configured_pools(&self) -> Vec<RemotePoolSpec> {
        let pools = self.remote_pools.as_ref().and_then(|pools| pools());
        pools.unwrap_or_default()
    }

    /// Refuse new work on the member `slot` was picked from its pool on, once that member has
    /// begun draining (#1237). Only for a fresh pick: a step bound to its member is never asked.
    pub(super) fn check_pick(&self, rc: &RunContext, agent: &AgentSpec, slot: &SessionSlot) -> Result<()> {
        let (Some(pool), Some(member)) = (&agent.pool, slot.remote_id()) else {
            return Ok(());
        };
        if !self.pool_draining(rc, pool).iter().any(|draining| draining == member) {
            return Ok(());
        }
        Err(refused(
            format!(
                "Remote {member} began draining from pool {pool} after it was picked for this step, so it takes no \
                 new work. Nothing was sent to it."
            ),
            "member-draining",
            member,
        ))
    }

    /// The members of pool `id` that are draining (#1237): those its entry lists under `draining`
    /// in the run's configuration generation or in the current one (or `remote_pools` with no
    /// generations). The current configuration counts so an operator draining a host reaches
    /// runs bound to an older generation too; either one saying so is enough. Read again on
    /// every pass of the slot queue, so a step already waiting does not go to a member that
    /// started draining meanwhile. A member the run's generation has but the current one no longer
    /// lists in that pool has left it, and counts as draining too (`pool_draining_members`).
    fn pool_draining(&self, rc: &RunContext, id: &str) -> Vec<String> {
        let own = rc.generation.borrow().clone();
        let current = self.generations.get().map(|generations| generations.current());
        if own.is_none() && current.is_none() {
            return pool_draining_members(id, Some(&self.configured_pools()), None);
        }
        let own = own.as_ref().map(|own| own.snapshot.config.pools.as_slice());
        let current = current.as_ref().map(|current| current.snapshot.config.pools.as_slice());
        pool_draining_members(id, own, current)
    }

    /// A session whose process exit could not be confirmed keeps its slot - the cap bounds live
    /// processes, and this one may still be running - and the operator hears about it: a warning
    /// here and `teardownUnconfirmed` in `agents.list`.
    pub(super) fn unconfirmed_teardown(
        &self,
        rc: &RunContext,
        slot: &SessionSlot,
        agent_id: &str,
        session_id: Option<&str>,
        error: &OrreryError,
    ) {
        slot.unconfirmed();
        let mut line = json!({ "agent": agent_id });
        if let Some(session_id) = session_id.filter(|id| !id.is_empty()) {
            line["sessionId"] = session_id.into();
        }
        line["error"] = json!(describe_error(error));
        rc.logger()
            .warn("agent process exit not confirmed; its session slot stays held", line);
    }

    /// This run and every run above it that this process is driving, nearest first.
    pub(super) fn run_ancestry(&self, rc: &RunContext) -> Vec<String> {
        let parent_of = |rc: &RunContext| given(&rc.state.borrow().run.parent_run_id).map(str::to_owned);
        let mut runs = vec![rc.id.clone()];
        let mut parent = parent_of(rc);
        for _ in 0..32 {
            let Some(id) = parent else { break };
            parent = self.live_run(&id).and_then(|run| parent_of(&run));
            runs.push(id);
        }
        runs
    }

    /// The plan priority of the work item this run (or the nearest ancestor run with one)
    /// belongs to: its `compute_schedule()` score. `None` outside a plan. Asked only when a
    /// step has to wait, so an uncapped daemon never computes a schedule here.
    async fn plan_priority(&self, rc: &RunContext) -> Result<Option<f64>> {
        let mut run = rc.state.borrow().run.clone();
        for _ in 0..16 {
            if given(&run.work_item_id).is_some() {
                break;
            }
            let parent = given(&run.parent_run_id).and_then(|parent| self.live_run(parent));
            let Some(parent) = parent else { break };
            run = parent.state.borrow().run.clone();
        }
        let Some(work_item_id) = given(&run.work_item_id) else {
            return Ok(None);
        };
        let Some(plan) = self.plan.plan_for_run(&run).await? else {
            return Ok(None);
        };
        let schedule = self.plan.schedule(&plan.id, ScheduleOptions::default()).await?;
        Ok(schedule.priorities.get(work_item_id).map(|priority| priority.score))
    }
}

/// The slot, unless the run was cancelled: then the slot goes back.
fn unless_cancelled(rc: &RunContext, slot: SessionSlot, picked: bool) -> Result<TakenSlot> {
    if rc.abort.signal().aborted() {
        slot.release();
        return Err(OrreryError::new(ErrorCode::Cancelled, "cancelled"));
    }
    Ok(TakenSlot { slot, picked })
}

/// A delegation refused before anything was sent. `profile` is the pool or the member it is about.
fn refused(message: String, reason: &str, profile: &str) -> OrreryError {
    OrreryError::new(ErrorCode::DelegationRefused, message)
        .with_details(json!({ "reason": reason, "profile": profile }))
}

/// No member of the pool is left to try: `tried` failed, and those still `left` are all draining.
fn pool_exhausted(id: &str, left: &[String], tried: &Tried) -> OrreryError {
    let failures = tried
        .iter()
        .map(|(member, error)| format!("{member}: {}", error.message()));
    let mut message = format!(
        "No member of pool {id} could take this step. Nothing was sent to run. {}",
        Vec::from_iter(failures).join(" ")
    );
    if !left.is_empty() {
        message.push_str(&format!(" Draining, so not tried: {}.", left.join(", ")));
    }
    let members = tried.iter().map(|(member, error)| {
        let reason = error.detail("reason").filter(|reason| !reason.is_null()).cloned();
        (member.clone(), reason.unwrap_or_else(|| json!(error.code())))
    });
    OrreryError::new(ErrorCode::DelegationRefused, message).with_details(json!({
        "reason": "pool-exhausted",
        "profile": id,
        "members": JsonObject::from_iter(members),
    }))
}

/// The remote daemon a delegating agent's sessions go to (#884), else `None`.
fn delegated_remote(agent: &AgentSpec) -> Option<String> {
    let remote = given(&agent.profile).filter(|_| agent.r#type == DAEMON_AGENT_TYPE);
    remote.map(str::to_owned)
}

/// The pool a pool agent delegates to, else `None`.
fn pool_of(agent: &AgentSpec) -> Option<&str> {
    agent.pool.as_deref().filter(|_| agent.r#type == DAEMON_AGENT_TYPE)
}

pub(super) fn is_pool_agent(agent: &AgentSpec) -> bool {
    pool_of(agent).is_some()
}

/// The spec a pool agent's session opens with (#1237): the member its slot was granted on as
/// `profile`, and no `pool`, so the delegating session goes to that one remote and records it.
/// Every other agent is returned as it is.
pub(super) fn pool_member_agent(mut agent: AgentSpec, member: Option<&str>) -> Result<AgentSpec> {
    let Some(pool) = pool_of(&agent) else { return Ok(agent) };
    let Some(member) = member else {
        let message = format!("no member of pool {pool} was chosen. Nothing was sent.");
        return Err(refused(message, "profile-invalid", pool));
    };
    agent.profile = Some(member.to_owned());
    agent.pool = None;
    Ok(agent)
}

/// The pool member whose session open failed before anything was sent there, so the step may
/// try another one (#1237): a delegation refusal or transport failure that names a member
/// not tried yet. A refusal of the pool itself, a cancel or anything else ends the step.
pub(super) fn pool_member_failure(error: &OrreryError, tried: &Tried) -> Option<String> {
    if !refused_or_unreached(error) || error.detail("poolMember") != Some(&Value::Bool(true)) {
        return None;
    }
    let member = error.detail("profile")?.as_str()?;
    (!tried.contains_key(member)).then(|| member.to_owned())
}

/// A pool agent's open that failed on the member its slot was granted on, with nothing sent:
/// marked so `open_session` may try another member. Only a refusal or transport failure that
/// names that member is marked; anything else is returned as it is.
pub(super) fn mark_pool_member(error: OrreryError, member: Option<&str>) -> OrreryError {
    let named = error.detail("profile").and_then(Value::as_str);
    if !refused_or_unreached(&error) || member.is_none() || named != member {
        return error;
    }
    let mut details = error.details().cloned().unwrap_or_default();
    details.insert("poolMember".to_owned(), true.into());
    error.with_details(details)
}

fn refused_or_unreached(error: &OrreryError) -> bool {
    error.is(ErrorCode::DelegationRefused) || error.is(ErrorCode::AgentTransport)
}
