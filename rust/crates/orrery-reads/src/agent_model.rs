//! The agent surface's model: `agents.list` and `agents.ping`, plus the change hook the
//! `agent.changed` notification hangs off.
//!
//! It sits beside `ReadModel` rather than inside it because health is not a projection of the
//! store. It lives in this process's memory (`AgentHealthTracker`), it is the same object the
//! engine writes to as it opens sessions, and `agents.ping` *creates* some of it by spawning
//! an agent. None of that is a read of a log, and a type called a read model should not be
//! the place a subprocess gets started.
//!
//! It is available to a read-only daemon all the same. `agents.ping` opens a session, shakes
//! hands and closes: no run, no lease, no event appended. What it changes is health, which
//! nobody else owns and which no `--read-only` promise is about.
//!
//! Claims come back with the list because the surface's second question, after "is it up", is
//! "and what is it working on", and a claim is the only record of that which outlives a step.
//! They are projected by `ReadModel` so there is one `ClaimView` in the daemon and not two.
//!
//! With the experimental flag `tailnet-hosts` on, and for a caller that also holds `config.read`,
//! the list also carries the active configuration's remote pools (#1237): each member, whether it is
//! draining and the cap this daemon has learned for it, beside `sessionSlots.inUse.remotes`, the
//! slots held on each remote. Otherwise neither is sent and the result is what it was before 2.19.

use std::collections::HashSet;
use std::rc::Rc;

use orrery_base::node_path::{is_absolute, join};
use orrery_base::{Clock, ErrorCode, Logger, Result, Subscription, describe_error, finish};
use orrery_contracts::agents::{AgentHealth, AgentHealthState as Health, AgentRegistry, OpenSessionOptions};
use orrery_engine::session_slots::SessionSlots;
use orrery_model::capabilities::{AgentCapabilities, ResolveCapabilitiesInput, resolve_capabilities};
use orrery_model::features::feature_enabled;
use orrery_model::generated::model_agent::SessionConfigOptionSelectOptions;
use orrery_model::secrets::secret_refs;
use orrery_model::{AgentSelector, AgentSpec, AgentType, EnvValue, HostSpec, OrreryConfig, SessionConfigOption};
use orrery_protocol::generated::agents::{
    AgentViewUsageLimits, AgentViewUsageLimitsWindows, RemotePoolMemberView, SessionSlotsViewInUse,
    SessionSlotsViewLimits,
};
use orrery_protocol::{
    AgentHealthState, AgentHostType, AgentModelView, AgentView, AgentsListResult, AgentsPingParams, AgentsPingResult,
    ClaimsListParams, RemotePoolView, SessionSlotsSummary, SessionSlotsView, ViewError, agent_kind_of,
};
use orrery_run::orchestrator::{OrchestratorControl, SessionFactory};
use orrery_sys::fs::sync;

use crate::agent_detect::{DEFAULT_PATHEXT, DELIMITER, DetectableAgent, process_var};
use crate::read_model::ReadModel;

/// What a remote daemon's `hello` has said of its session cap; `cap` is absent when it set none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LearnedCap {
    pub cap: Option<i64>,
}

pub struct AgentModelOptions {
    pub orchestrator: Rc<dyn OrchestratorControl>,
    /// Opens the session `agents.ping` shakes hands with: the orchestrator's own, so a test can hand
    /// it one that does not spawn anything. Read at each ping: a daemon wraps its factory while it starts.
    pub session_factory: Rc<dyn Fn() -> Rc<dyn SessionFactory>>,
    /// The orchestrator's.
    pub session_slots: SessionSlots,
    pub logger: Option<Rc<dyn Logger>>,
    /// Supplies the `claims` half of `agents.list`; without it the list carries none.
    pub reads: Option<Rc<ReadModel>>,
    /// Defaults to the orchestrator's own clock, so a test can pin every `asOf`.
    pub clock: Option<Rc<dyn Clock>>,
    /// The active configuration, whose pools and remotes (#1237) are read at each `agents.list`.
    /// Without it the list carries no pools even with `tailnet-hosts` on.
    pub pools: Option<Rc<dyn Fn() -> Rc<OrreryConfig>>>,
    /// What this daemon has learned of a remote's session cap (`RemoteCapacity::learned`), by
    /// `remotes[].id`; `None` until the remote has answered once.
    pub remote_cap: Option<Rc<dyn Fn(&str) -> Option<LearnedCap>>>,
}

/// What a run-driven change carries with it, so `agent.changed` can name the run.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentChange {
    pub agent: AgentView,
    pub at: String,
}

pub struct AgentModel {
    orc: Rc<dyn OrchestratorControl>,
    session_factory: Rc<dyn Fn() -> Rc<dyn SessionFactory>>,
    session_slots: SessionSlots,
    logger: Option<Rc<dyn Logger>>,
    reads: Option<Rc<ReadModel>>,
    clock: Rc<dyn Clock>,
    pools: Option<Rc<dyn Fn() -> Rc<OrreryConfig>>>,
    remote_cap: Option<Rc<dyn Fn(&str) -> Option<LearnedCap>>>,
}

impl AgentModel {
    pub fn new(options: AgentModelOptions) -> Self {
        let clock = options
            .clock
            .unwrap_or_else(|| Clone::clone(options.orchestrator.clock()));
        AgentModel {
            orc: options.orchestrator,
            session_factory: options.session_factory,
            session_slots: options.session_slots,
            logger: options.logger,
            reads: options.reads,
            clock,
            pools: options.pools,
            remote_cap: options.remote_cap,
        }
    }

    /// Be told when an agent's health changes. One listener on the tracker, however many
    /// subscriptions are open: see `AgentHealthTracker::on_change` for why this is a listener
    /// and why `last_seen_at` moving is not a change.
    #[must_use = "dropping the subscription removes the listener"]
    pub fn on_change(&self, listener: impl Fn(AgentChange) + 'static) -> Subscription {
        let (orc, clock) = (self.orc.clone(), self.clock.clone());
        self.orc.agents().health.on_change(move |health| {
            listener(AgentChange {
                agent: agent_view(health, &orc.agents()),
                at: health.last_contact.clone().unwrap_or_else(|| clock.iso_now()),
            });
        })
    }

    /// Every *configured* agent with its health, and what is claimed right now. An agent this
    /// process has never contacted is `unknown` rather than absent: the card has a state to
    /// render instead of a fabricated default, and a freshly restarted daemon says `unknown`
    /// for all of them because health does not survive a restart and must not pretend to.
    ///
    /// `pools`: the caller holds `config.read` as well, decided by the method.
    pub async fn agents_list(&self, pools: bool) -> Result<AgentsListResult> {
        let registry = self.orc.agents();
        let agents = registry
            .list_health()
            .iter()
            .map(|health| agent_view(health, &registry))
            .collect();
        let claims = match &self.reads {
            Some(reads) => reads.claims_list(&ClaimsListParams::default(), None).await?.claims,
            None => Vec::new(),
        };
        let slots = self.session_slots.view();
        // Pools and per-remote use (#1237) only with the flag on and for a caller entitled to them.
        // Otherwise, the 2.18 result.
        let pools = if pools && feature_enabled("tailnet-hosts") {
            self.pool_views()
        } else {
            None
        };
        Ok(AgentsListResult {
            agents,
            claims,
            session_slots: Some(SessionSlotsView {
                limits: SessionSlotsViewLimits {
                    max_agent_sessions: slots.limits.max_agent_sessions,
                    agent_slot_wait_ms: slots.limits.agent_slot_wait_ms,
                    agents: slots.limits.agents,
                    hosts: slots.limits.hosts,
                },
                in_use: SessionSlotsViewInUse {
                    total: slots.in_use.total,
                    agents: slots.in_use.agents,
                    hosts: slots.in_use.hosts,
                    remotes: pools.is_some().then_some(slots.in_use.remotes),
                },
                queued: slots.queued as i64,
                teardown_unconfirmed: Some(slots.teardown_unconfirmed as i64),
            }),
            pools,
            as_of: self.clock.iso_now(),
        })
    }

    /// Each configured pool with its members, as the active configuration has them now, or
    /// `None` when this model was given no configuration to read them from. A member the
    /// config does not list under `remotes[]` cannot pass validation, so its name is simply
    /// absent rather than guessed.
    fn pool_views(&self) -> Option<Vec<RemotePoolView>> {
        let config = self.pools.as_ref()?();
        let member = |id: &String, draining: bool| {
            let learned = self.remote_cap.as_ref().and_then(|cap| cap(id));
            RemotePoolMemberView {
                id: id.clone(),
                name: config
                    .remotes
                    .iter()
                    .find(|remote| remote.id == *id)
                    .and_then(|remote| remote.name.clone()),
                draining,
                cap: learned.and_then(|learned| learned.cap),
                cap_known: learned.is_some(),
            }
        };
        let views = config.pools.iter().map(|pool| {
            let draining = pool.draining.as_deref().unwrap_or(&[]);
            RemotePoolView {
                id: pool.id.clone(),
                name: pool.name.clone(),
                members: pool
                    .remotes
                    .iter()
                    .map(|id| member(id, draining.contains(id)))
                    .collect(),
            }
        });
        Some(views.collect())
    }

    /// A configured agent as `agents.detect` may look for it (#1370): the command `agents.list`
    /// already shows, whether its host is this machine, and its literal `env.PATH` when it sets one.
    /// `None` for an id that is not configured, which refuses the detection.
    pub fn detectable(&self, id: &str) -> Option<DetectableAgent> {
        let registry = self.orc.agents();
        let spec = registry.list_agents().into_iter().find(|agent| agent.id == id)?;
        Some(DetectableAgent {
            command: if spec.r#type == AgentType::OrreryDaemon {
                String::new()
            } else {
                spec.command.clone()
            },
            local: host_type(&registry, &spec.host_id) == Some(AgentHostType::Local),
            path: literal(&spec, "PATH").map(str::to_owned),
        })
    }

    /// The daemon-wide part of the session slots, for `hello` (#873).
    pub fn session_slots_summary(&self) -> SessionSlotsSummary {
        let view = self.session_slots.view();
        SessionSlotsSummary {
            max_agent_sessions: view.limits.max_agent_sessions,
            in_use: view.in_use.total,
            queued: view.queued as i64,
        }
    }

    /// Spawn the agent, complete the ACP handshake, close, and record what happened: the same
    /// thing a step does when it opens a session, done deliberately rather than as a side
    /// effect. The handshake runs in *this* process, so what it proves is that the daemon can
    /// reach the agent, which is the question the button is asking.
    ///
    /// A failed handshake is a result and not an error: "this agent is down, and here is why"
    /// is exactly what the caller wanted to know, and an error envelope would lose the health
    /// that was recorded alongside it.
    pub async fn ping(&self, params: &AgentsPingParams) -> Result<AgentsPingResult> {
        let registry = self.orc.agents();
        // A selector that resolves to nothing *is* an error: there is no agent to report on.
        let resolved = registry.resolve(&AgentSelector::String(params.agent_id.clone()))?;
        let (agent, host) = (resolved.agent, resolved.host);
        let cwd = match (&params.cwd, host.spec()) {
            (Some(cwd), _) => cwd.clone(),
            (None, spec) if spec.workspace_root().is_some() => spec.workspace_root().unwrap_or_default().to_owned(),
            (None, HostSpec::Local(_)) => std::env::current_dir()
                .map_err(orrery_base::OrreryError::foreign)?
                .to_string_lossy()
                .into_owned(),
            (None, HostSpec::Ssh(_)) => "/tmp".to_owned(),
        };
        // A diagnostic ping has no server-verified use check for secret references (#336), so it
        // never delivers one: an agent that uses one is not started, and its health is not
        // touched, since nothing about the agent was learned.
        let mut refs: Vec<&str> = Vec::new();
        for env in std::iter::once(&agent.env).chain(agent.mcp_servers.iter().map(|server| &server.env)) {
            for (_, secret) in secret_refs(env) {
                if !refs.contains(&secret.secret.as_str()) {
                    refs.push(&secret.secret);
                }
            }
        }
        if !refs.is_empty() {
            let named: Vec<String> = refs.iter().map(|id| format!("'{id}'")).collect();
            return Ok(AgentsPingResult {
                error: Some(ViewError {
                    code: ErrorCode::ConfigInvalid.as_str().to_owned(),
                    message: format!(
                        "agent '{}' uses secret references ({}), which a ping does not deliver; it is not started",
                        agent.id,
                        named.join(", ")
                    ),
                }),
                ..AgentsPingResult::new(
                    agent_view(&registry.health.get(&agent.id), &registry),
                    false,
                    self.clock.iso_now(),
                )
            });
        }
        // The agent's own scope (#335): what a step with no workflow or node selection would get.
        let scoped = resolve_capabilities(ResolveCapabilitiesInput {
            catalog: Some(&registry.capabilities().catalog),
            agent: AgentCapabilities {
                id: &agent.id,
                mcp_servers: &agent.mcp_servers,
                capabilities: agent.capabilities.as_ref(),
            },
            workflow: None,
            node: None,
            skill_digest: None,
        });
        // A ping has no run, so no owner whose grant could give it a catalog server (#337): it
        // starts only the agent's own inline servers.
        let own_servers = scoped.manifest.mcp_servers.into_iter().filter(|server| !server.catalog);
        let spec = AgentSpec {
            mcp_servers: own_servers.map(|server| server.server).collect(),
            ..(*agent).clone()
        };
        let options = OpenSessionOptions {
            secrets: Some((*registry.secrets()).clone()),
            logger: self.logger.clone(),
            clock: Some(self.clock.clone()),
            ..OpenSessionOptions::new(host, spec, cwd)
        };
        let (factory, clock) = ((self.session_factory)(), self.clock.clone());
        let include_models = params.include_models == Some(true);
        // What it opens it closes, also when nobody waits for the answer any more.
        finish(async move {
            let handshake = registry.health.begin(&agent.id);
            match factory.open(options, None).await {
                Ok(session) => {
                    let health = handshake.ok();
                    // Read before the close, and only when asked (#2260): the options are the session's.
                    let models = include_models.then(|| offered_models(&session.config_options()));
                    let _ = session.close().await;
                    Ok(AgentsPingResult {
                        round_trip_ms: health.round_trip_ms,
                        models,
                        ..AgentsPingResult::new(agent_view(&health, &registry), true, clock.iso_now())
                    })
                }
                Err(error) => {
                    let health = handshake.failed(&error);
                    let described = describe_error(&error);
                    Ok(AgentsPingResult {
                        error: Some(ViewError {
                            code: described.code.to_string(),
                            message: described.message,
                        }),
                        ..AgentsPingResult::new(agent_view(&health, &registry), false, clock.iso_now())
                    })
                }
            }
        })
        .await
    }
}

/// The models a session offers (#2260): its `category: "model"` select, groups flattened, as new
/// `{ id, name }` objects in the agent's order. Nothing else an option carries (its current value,
/// descriptions, any other option) leaves the daemon. Empty when there is no such select. An entry
/// without a usable id is left out and a repeated id is sent once.
fn offered_models(options: &[SessionConfigOption]) -> Vec<AgentModelView> {
    let select = options.iter().find_map(|option| match option {
        SessionConfigOption::Select(select) if select.category.as_deref() == Some("model") => Some(select),
        _ => None,
    });
    let choices = match select.map(|select| &select.options) {
        Some(SessionConfigOptionSelectOptions::Options(options)) => options.iter().collect(),
        Some(SessionConfigOptionSelectOptions::Groups(groups)) => {
            groups.iter().flat_map(|group| &group.options).collect()
        }
        None => Vec::new(),
    };
    let mut seen = HashSet::new();
    choices
        .into_iter()
        .filter(|choice| !choice.value.is_empty() && seen.insert(choice.value.as_str()))
        .map(|choice| AgentModelView {
            id: choice.value.clone(),
            name: if choice.name.is_empty() {
                choice.value.clone()
            } else {
                choice.name.clone()
            },
        })
        .collect()
}

/// Health plus the configuration it is health *of*. `host_id` and `roles` come from the spec
/// rather than the tracker, because the tracker is keyed by id and knows nothing else; an
/// agent whose spec has gone (a config edit between the handshake and the read) keeps its
/// health and loses its host, which is truer than dropping the row.
///
/// `host_type` comes from the host that spec names, and is omitted when there is no such host
/// to ask, which is the same edit, one step further on. A card that cannot say `local` or
/// `ssh` says neither rather than the commoner of the two (RULES.md rule 12).
fn agent_view(health: &AgentHealth, registry: &AgentRegistry) -> AgentView {
    let spec = registry
        .list_agents()
        .into_iter()
        .find(|agent| agent.id == health.agent_id);
    let mut view = AgentView {
        // `lastHandshakeAt` on the wire, `last_contact` in the tracker: the wire name says which
        // of the two timestamps it is, and the tracker's predates the second one (#227).
        last_handshake_at: health.last_contact.clone(),
        last_seen_at: health.last_seen_at.clone(),
        round_trip_ms: health.round_trip_ms,
        last_error: health.last_error.as_ref().map(|error| ViewError {
            code: error.code.clone(),
            message: error.message.clone(),
        }),
        usage_limits: health.usage_limits.as_ref().map(|limits| AgentViewUsageLimits {
            observed_at: limits.observed_at.clone(),
            plan: limits.plan.clone(),
            windows: limits
                .windows
                .iter()
                .map(|window| AgentViewUsageLimitsWindows {
                    name: window.name.clone(),
                    used_percent: window.used_percent,
                    window_duration_mins: window.window_duration_mins,
                    resets_at: window.resets_at.clone(),
                })
                .collect(),
        }),
        ..AgentView::new(
            health.agent_id.clone(),
            String::new(),
            Vec::new(),
            match health.state {
                Health::Unknown => AgentHealthState::Unknown,
                Health::Ok => AgentHealthState::Ok,
                Health::Degraded => AgentHealthState::Degraded,
                Health::Down => AgentHealthState::Down,
            },
            health.consecutive_failures,
        )
    };
    let Some(spec) = spec else { return view };
    // What the agent is (#1369): its display name, its kind, the executable and its default
    // model. Never its arguments or environment, which may carry values a card has no use for.
    let filled = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
    view.name = filled(&spec.name);
    view.kind = Some(agent_kind_of(spec.r#type.as_str(), &spec.command, &spec.args).to_owned());
    if spec.r#type != AgentType::OrreryDaemon && !spec.command.is_empty() {
        view.command = Some(spec.command.clone());
    }
    view.default_model = filled(&spec.default_model);
    view.host_id = spec.host_id.clone();
    view.host_type = host_type(registry, &spec.host_id);
    view.roles = spec.roles.clone();
    view.command_missing =
        view.host_type == Some(AgentHostType::Local) && command_missing(&spec.command, literal(&spec, "PATH"));
    view
}

fn host_type(registry: &AgentRegistry, host_id: &str) -> Option<AgentHostType> {
    match registry.host(host_id).ok()?.spec() {
        HostSpec::Local(_) => Some(AgentHostType::Local),
        HostSpec::Ssh(_) => Some(AgentHostType::Ssh),
    }
}

/// A variable the agent's `env` sets as a literal.
fn literal<'a>(spec: &'a AgentSpec, name: &str) -> Option<&'a str> {
    match spec.env.get(name)? {
        EnvValue::String(value) => Some(value),
        EnvValue::SecretRef(_) => None,
    }
}

/// Whether there is certainly nothing usable at `path`: no entry, a non-directory in the way, or an
/// entry that is not a file. A path that could not be looked at (permissions, a symlink loop,
/// anything else) is not: only what is certain lets an agent be called missing.
fn absent(path: &str) -> bool {
    match sync::stat(path) {
        Ok(found) => !found.is_file(),
        Err(error) => matches!(error.code, "ENOENT" | "ENOTDIR"),
    }
}

/// Whether a local agent's command names nothing on this host (#1200): an absolute path with no
/// file there, or a bare name found on no directory of the agent's `PATH` (its own `env.PATH`
/// when the config sets one as a literal, else this daemon's). A relative path resolves against
/// a run's workspace, which an agent read does not have, so it is never reported, and neither
/// is an empty command: both are left to the handshake. Only "certainly missing" is said: a
/// candidate that could not be looked at keeps the agent `unknown`, and a command that is there
/// may still fail to start, which the handshake reports as `down`.
fn command_missing(command: &str, own_path: Option<&str>) -> bool {
    if command.is_empty() {
        return false;
    }
    if is_absolute(command) {
        return absent(command);
    }
    if command.contains(['\\', '/']) {
        return false;
    }
    let path = own_path
        .map(str::to_owned)
        .or_else(|| process_var("PATH"))
        .unwrap_or_default();
    let configured = if cfg!(windows) {
        process_var("PATHEXT").unwrap_or_else(|| DEFAULT_PATHEXT.to_owned())
    } else {
        String::new()
    };
    let extensions = std::iter::once("").chain(configured.split(';').filter(|_| cfg!(windows)));
    path.split(DELIMITER).filter(|dir| !dir.is_empty()).all(|dir| {
        extensions
            .clone()
            .all(|extension| absent(&join(&[dir, &format!("{command}{extension}")])))
    })
}
