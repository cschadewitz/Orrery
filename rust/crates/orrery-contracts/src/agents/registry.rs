//! The registry the engine looks agents up in, and handshake health per agent. From
//! packages/agents/src/hosts/registry.ts.
//!
//! The hosts themselves are `orrery-hosts`', above this crate, so [`AgentRegistry::from_config`]
//! takes the function that makes one (`orrery_hosts::create_host`).

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{Clock, ErrorCode, Listeners, OrreryError, Result, Subscription, describe_error, json, system_clock};
use orrery_js::date;
use serde::{Deserialize, Serialize};

use super::host::AgentHost;
use super::model::{
    AgentSelector, AgentSelectorRole, AgentSpec, CapabilitiesConfig, HostSpec, RunOverrides, RunOverridesModel,
    SecretsConfig,
};
use super::usage_limits::{AgentUsageLimits, AgentUsageWindow};

/// How an agent answered the last time Orrery tried to talk to it.
///
/// - `Unknown`: never contacted in this process. It is a real state, not a missing one: health is
///   held in memory only (see [`AgentHealthTracker`]), so a freshly started daemon says `unknown`
///   for every agent rather than claiming `ok`.
/// - `Ok`: the handshake succeeded first time.
/// - `Degraded`: the handshake succeeded, but only after a failed one. There is deliberately **no
///   latency rule**: Orrery has no data yet for a defensible round-trip bound over ssh, and a wrong
///   bound paints healthy agents amber. The round trip is recorded regardless, so a bound can be
///   added once real numbers exist.
/// - `Down`: the last handshake failed (a spawn that never came up, a timeout, a protocol error).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentHealthState {
    Unknown,
    Ok,
    Degraded,
    Down,
}

/// Why a handshake failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentHealthError {
    pub code: String,
    pub message: String,
}

/// Handshake health for one agent: the state, when it was last established and what it cost.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentHealth {
    pub agent_id: String,
    pub state: AgentHealthState,
    /// ISO time of the last handshake attempt, successful or not. Absent while `unknown`. This is
    /// what `state`, `round_trip_ms` and `consecutive_failures` are all about, and it is
    /// `lastHandshakeAt` on the wire (#227).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_contact: Option<String>,
    /// ISO time of the last sign of life of any kind - a handshake, or a line of output from a
    /// session opened long before (`touch`). Never older than `last_contact`, and usually newer: a
    /// per-run pooled session handshakes once and then talks for an hour, so a card that read
    /// `last_contact` alone would say an agent mid-sentence was last heard from at 09:04 (#227).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<String>,
    /// Round trip of the last *successful* handshake, in ms - spawn through `initialize` and
    /// `session/new`. It survives a later failure, so a `down` agent still reports what it cost
    /// when it last worked; absent until one succeeds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round_trip_ms: Option<i64>,
    /// Failed handshakes since the last successful one. Non-zero exactly while `down`.
    pub consecutive_failures: i64,
    /// Why the last handshake failed. Kept only while `down`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<AgentHealthError>,
    /// The usage limits of the login the agent runs on, as its last session reported them (#1179).
    /// Absent until a session reports some, and once one says what it reported no longer holds. A
    /// handshake leaves them as they are: they describe the login, not the connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_limits: Option<AgentUsageLimits>,
}

impl AgentHealth {
    fn unknown(agent_id: &str) -> Self {
        AgentHealth {
            agent_id: agent_id.to_owned(),
            state: AgentHealthState::Unknown,
            last_contact: None,
            last_seen_at: None,
            round_trip_ms: None,
            consecutive_failures: 0,
            last_error: None,
            usage_limits: None,
        }
    }
}

/// The windows of `limits` that have less than `percent_left` percent left and have not reset by
/// `now` (ms), lowest first: what a usage hold is about (#1179). A window whose reset time has
/// passed is known to have started over, so it holds nothing.
pub fn usage_windows_below(limits: Option<&AgentUsageLimits>, percent_left: f64, now: i64) -> Vec<AgentUsageWindow> {
    let Some(limits) = limits else { return Vec::new() };
    let has_reset = |window: &AgentUsageWindow| {
        let resets_at = window.resets_at.as_deref().and_then(date::parse);
        resets_at.is_some_and(|at| at <= now)
    };
    let mut below: Vec<_> = limits
        .windows
        .iter()
        .filter(|window| !has_reset(window) && 100.0 - window.used_percent < percent_left)
        .cloned()
        .collect();
    below.sort_by(|a, b| b.used_percent.total_cmp(&a.used_percent));
    below
}

/// Recording the two ends of one handshake, with the round trip measured by the tracker.
pub struct HandshakeRecorder {
    tracker: AgentHealthTracker,
    agent_id: String,
    started: i64,
}

impl HandshakeRecorder {
    pub fn ok(&self) -> AgentHealth {
        let round_trip = self.tracker.0.clock.now() - self.started;
        self.tracker.record_handshake(&self.agent_id, round_trip)
    }

    pub fn failed(&self, error: &OrreryError) -> AgentHealth {
        self.tracker.record_failure(&self.agent_id, error)
    }
}

struct Tracked {
    clock: Rc<dyn Clock>,
    by_agent: RefCell<IndexMap<String, AgentHealth>>,
    listeners: Listeners<AgentHealth>,
}

/// Handshake health per agent, derived from work that already happens rather than polled: every
/// session the engine opens is a successful handshake and every spawn that fails is evidence of
/// the opposite. Nothing here spawns an agent nobody asked for.
///
/// In-process only, and deliberately so: persisting it would put state in the store that the event
/// log does not own. The accepted cost is that a restart forgets everything and every agent reads
/// `unknown` again until first contact.
///
/// Clones share one tracker.
#[derive(Clone)]
pub struct AgentHealthTracker(Rc<Tracked>);

impl AgentHealthTracker {
    pub fn new(clock: Rc<dyn Clock>) -> Self {
        AgentHealthTracker(Rc::new(Tracked {
            clock,
            by_agent: RefCell::default(),
            listeners: Listeners::new(),
        }))
    }

    /// Be told when an agent's handshake health changes. A listener, not a poll: the daemon's
    /// `agent.changed` notification hangs off this, and a poller would have to run whether or not
    /// anything was watching and would still be a tick behind the thing it watched.
    ///
    /// It fires on `record_handshake`, `record_failure` and `record_usage_limits`, and deliberately
    /// **not** on `touch`. `touch` runs once per coalesced batch of agent output; a notification
    /// each would be the firehose the daemon's 100 ms `agent.update` window exists to avoid, and
    /// what it moves - `last_seen_at` - is a number a surface can read on its next `agents.list`
    /// without anyone having been told.
    pub fn on_change(&self, listener: impl Fn(&AgentHealth) + 'static) -> Subscription {
        self.0.listeners.subscribe(listener)
    }

    fn set(&self, health: AgentHealth) -> AgentHealth {
        self.0
            .by_agent
            .borrow_mut()
            .insert(health.agent_id.clone(), health.clone());
        self.0.listeners.emit(&health);
        health
    }

    /// Health for one agent; `unknown` for one never contacted in this process.
    pub fn get(&self, agent_id: &str) -> AgentHealth {
        let known = self.0.by_agent.borrow().get(agent_id).cloned();
        known.unwrap_or_else(|| AgentHealth::unknown(agent_id))
    }

    /// Every agent contacted in this process, in first-contact order.
    pub fn list(&self) -> Vec<AgentHealth> {
        self.0.by_agent.borrow().values().cloned().collect()
    }

    /// Start timing a handshake. Call `ok()` when the session is open or `failed(e)` when the spawn
    /// or the ACP handshake failed; the round trip is the span between.
    pub fn begin(&self, agent_id: &str) -> HandshakeRecorder {
        HandshakeRecorder {
            tracker: self.clone(),
            agent_id: agent_id.to_owned(),
            started: self.0.clock.now(),
        }
    }

    /// A handshake completed. It is `degraded` rather than `ok` when a handshake with this agent
    /// failed since the last successful one - that is what "only after a retry" means, and the
    /// engine's step retry budget is what produces the retry.
    pub fn record_handshake(&self, agent_id: &str, round_trip_ms: i64) -> AgentHealth {
        let prior = self.get(agent_id);
        let at = self.0.clock.iso_now();
        self.set(AgentHealth {
            agent_id: agent_id.to_owned(),
            state: if prior.consecutive_failures > 0 {
                AgentHealthState::Degraded
            } else {
                AgentHealthState::Ok
            },
            last_contact: Some(at.clone()),
            last_seen_at: Some(at),
            round_trip_ms: Some(round_trip_ms),
            consecutive_failures: 0,
            last_error: None,
            usage_limits: prior.usage_limits,
        })
    }

    /// A spawn or handshake failed. The agent is `down` until one succeeds.
    pub fn record_failure(&self, agent_id: &str, error: &OrreryError) -> AgentHealth {
        let prior = self.get(agent_id);
        let described = describe_error(error);
        let at = self.0.clock.iso_now();
        self.set(AgentHealth {
            agent_id: agent_id.to_owned(),
            state: AgentHealthState::Down,
            last_contact: Some(at.clone()),
            last_seen_at: Some(at),
            round_trip_ms: prior.round_trip_ms,
            consecutive_failures: prior.consecutive_failures + 1,
            last_error: Some(AgentHealthError {
                code: described.code.to_string(),
                message: described.message,
            }),
            usage_limits: prior.usage_limits,
        })
    }

    /// A session reported the usage limits of the agent's login (#1179), or (`None`) that what it
    /// reported no longer holds. Listeners hear it, so a card shows the limits as they move; an
    /// agent never contacted in this process gets health of its own, still `unknown`.
    pub fn record_usage_limits(&self, agent_id: &str, limits: Option<AgentUsageLimits>) -> AgentHealth {
        self.set(AgentHealth {
            usage_limits: limits,
            ..self.get(agent_id)
        })
    }

    /// An agent said something. Moves `last_seen_at` and nothing else - not `state`, not
    /// `consecutive_failures`, not `last_contact` - because output over an existing session is
    /// evidence the session is alive, not evidence of a new handshake.
    ///
    /// It has to be cheap: it is called once per coalesced batch of agent output, which is often.
    /// No listeners, and nothing recorded for an agent that has never been contacted (there is no
    /// session to be speaking over).
    pub fn touch(&self, agent_id: &str) {
        if let Some(health) = self.0.by_agent.borrow_mut().get_mut(agent_id) {
            health.last_seen_at = Some(self.0.clock.iso_now());
        }
    }

    /// Forget everything, as a restart would. Listeners survive: they belong to the watcher.
    pub fn reset(&self) {
        self.0.by_agent.borrow_mut().clear();
    }
}

/// What a selector names: the agent, and the host it runs on.
#[derive(Clone)]
pub struct ResolvedAgent {
    pub agent: Rc<AgentSpec>,
    pub host: Rc<dyn AgentHost>,
}

/// The `capabilities` catalog (#335) agents select from, and the directory its relative skill paths
/// resolve against: the config file's.
#[derive(Clone, Default)]
pub struct CapabilityCatalog {
    pub catalog: Rc<CapabilitiesConfig>,
    pub base_dir: Option<String>,
}

/// What a registry is made from: the parts of the resolved config it holds.
#[derive(Clone, Default)]
pub struct AgentRegistryConfig {
    pub hosts: Vec<HostSpec>,
    pub agents: Vec<AgentSpec>,
    pub roles: IndexMap<String, String>,
    pub capabilities: Option<CapabilitiesConfig>,
    pub secrets: Option<SecretsConfig>,
}

#[derive(Default)]
struct Configured {
    hosts: IndexMap<String, Rc<dyn AgentHost>>,
    agents: IndexMap<String, Rc<AgentSpec>>,
    roles: IndexMap<String, String>,
}

/// Why a registry cannot be written to.
#[derive(Clone, Copy)]
enum ReadOnly {
    /// A `with_overrides` view shares the parent's maps, so it must not write to them.
    RunView,
    /// A configuration generation never changes.
    Generation,
}

/// Resolves hosts and agents from config; the engine's single lookup point.
pub struct AgentRegistry {
    /// Shared with every `with_overrides` view.
    configured: Rc<RefCell<Configured>>,
    /// Handshake health for the agents in this registry; fed by whoever opens a session.
    pub health: AgentHealthTracker,
    /// A run's `overrides.roles`, consulted before `roles`. Only set on a `with_overrides` view.
    role_overrides: IndexMap<String, String>,
    read_only: Option<ReadOnly>,
    capabilities: RefCell<CapabilityCatalog>,
    /// Where each secret reference is read, and on which host (#336).
    secrets: RefCell<Rc<SecretsConfig>>,
}

impl Default for AgentRegistry {
    fn default() -> Self {
        Self::new(system_clock())
    }
}

impl AgentRegistry {
    pub fn new(clock: Rc<dyn Clock>) -> Self {
        AgentRegistry {
            configured: Rc::default(),
            health: AgentHealthTracker::new(clock),
            role_overrides: IndexMap::new(),
            read_only: None,
            capabilities: RefCell::default(),
            secrets: RefCell::default(),
        }
    }

    pub fn from_config(
        config: AgentRegistryConfig,
        clock: Rc<dyn Clock>,
        config_dir: Option<String>,
        make_host: impl Fn(HostSpec) -> Rc<dyn AgentHost>,
    ) -> Result<Self> {
        let registry = AgentRegistry::new(clock);
        registry.set_capabilities(config.capabilities, config_dir)?;
        registry.set_secrets(config.secrets)?;
        for host in config.hosts {
            registry.add_host(make_host(host))?;
        }
        for agent in config.agents {
            registry.add_agent(agent)?;
        }
        for (role, id) in config.roles {
            registry.map_role(role, id)?;
        }
        Ok(registry)
    }

    /// This registry, never to be written to again: a configuration generation's.
    pub fn sealed(self) -> Self {
        AgentRegistry {
            read_only: Some(ReadOnly::Generation),
            ..self
        }
    }

    fn writable(&self, what: &str) -> Result<()> {
        let message = match self.read_only {
            None => return Ok(()),
            Some(ReadOnly::RunView) => format!("cannot {what} on a run-scoped agent registry view"),
            Some(ReadOnly::Generation) => "configuration generation registries are immutable".to_owned(),
        };
        Err(OrreryError::new(ErrorCode::NotSupported, message).with_details(json!({})))
    }

    pub fn add_host(&self, host: Rc<dyn AgentHost>) -> Result<&Self> {
        self.writable("add a host")?;
        let id = host.id().to_owned();
        self.configured.borrow_mut().hosts.insert(id, host);
        Ok(self)
    }

    pub fn add_agent(&self, spec: AgentSpec) -> Result<&Self> {
        self.writable("add an agent")?;
        self.configured
            .borrow_mut()
            .agents
            .insert(spec.id.clone(), Rc::new(spec));
        Ok(self)
    }

    /// Install the capability catalog (#335). `base_dir` anchors relative skill paths.
    pub fn set_capabilities(&self, catalog: Option<CapabilitiesConfig>, base_dir: Option<String>) -> Result<&Self> {
        self.writable("set capabilities")?;
        *self.capabilities.borrow_mut() = CapabilityCatalog {
            catalog: Rc::new(catalog.unwrap_or_default()),
            base_dir,
        };
        Ok(self)
    }

    /// Install the secret reference catalog (#336). Metadata only: never a value.
    pub fn set_secrets(&self, secrets: Option<SecretsConfig>) -> Result<&Self> {
        self.writable("set secrets")?;
        *self.secrets.borrow_mut() = Rc::new(secrets.unwrap_or_default());
        Ok(self)
    }

    pub fn secrets(&self) -> Rc<SecretsConfig> {
        self.secrets.borrow().clone()
    }

    pub fn capabilities(&self) -> CapabilityCatalog {
        self.capabilities.borrow().clone()
    }

    pub fn map_role(&self, role: String, agent_id: String) -> Result<&Self> {
        self.writable("map a role")?;
        self.configured.borrow_mut().roles.insert(role, agent_id);
        Ok(self)
    }

    /// A read-only view of this registry for one run (#186): `resolve` by role consults
    /// `overrides.roles` first, then the config's role mapping. Hosts, agents and health are shared
    /// with this registry, which is never mutated. Resolving by id is unchanged. With no role
    /// overrides the view would behave exactly like this registry, so this registry is it.
    pub fn with_overrides(self: &Rc<Self>, overrides: Option<&RunOverrides>) -> Rc<AgentRegistry> {
        let roles = match overrides.and_then(|overrides| overrides.roles.as_ref()) {
            Some(roles) if !roles.is_empty() => roles,
            _ => return self.clone(),
        };
        let mut role_overrides = self.role_overrides.clone();
        role_overrides.extend(roles.clone());
        Rc::new(AgentRegistry {
            configured: self.configured.clone(),
            health: self.health.clone(),
            role_overrides,
            read_only: Some(ReadOnly::RunView),
            capabilities: self.capabilities.clone(),
            secrets: self.secrets.clone(),
        })
    }

    fn known_agents(&self) -> Vec<String> {
        self.configured.borrow().agents.keys().cloned().collect()
    }

    fn agent(&self, id: &str) -> Result<Rc<AgentSpec>> {
        let agent = self.configured.borrow().agents.get(id).cloned();
        agent.ok_or_else(|| {
            OrreryError::new(ErrorCode::AgentNotFound, format!("agent '{id}' not configured"))
                .with_details(json!({ "known": self.known_agents() }))
        })
    }

    /// Every agent a selection record names must be configured. Fails with `AGENT_NOT_FOUND` with
    /// the known set, in the same words `resolve` uses.
    pub fn validate_overrides(&self, overrides: &RunOverrides) -> Result<()> {
        let roles = overrides.roles.iter().flat_map(IndexMap::values);
        let models = match &overrides.model {
            Some(RunOverridesModel::Map(models)) => Some(models.keys()),
            Some(RunOverridesModel::String(_)) | None => None,
        };
        roles
            .chain(models.into_iter().flatten())
            .try_for_each(|id| self.agent(id).map(drop))
    }

    pub fn host(&self, id: &str) -> Result<Rc<dyn AgentHost>> {
        let configured = self.configured.borrow();
        configured.hosts.get(id).cloned().ok_or_else(|| {
            OrreryError::new(ErrorCode::AgentHostNotFound, format!("host '{id}' not configured"))
                .with_details(json!({ "known": Vec::from_iter(configured.hosts.keys()) }))
        })
    }

    pub fn has_host(&self, id: &str) -> bool {
        self.configured.borrow().hosts.contains_key(id)
    }

    pub fn list_hosts(&self) -> Vec<Rc<dyn AgentHost>> {
        self.configured.borrow().hosts.values().cloned().collect()
    }

    /// Explicit mappings; implicit `AgentSpec.roles` still resolve in registration order.
    pub fn list_roles(&self) -> IndexMap<String, String> {
        let mut roles = self.configured.borrow().roles.clone();
        roles.extend(self.role_overrides.clone());
        roles
    }

    pub fn list_agents(&self) -> Vec<Rc<AgentSpec>> {
        self.configured.borrow().agents.values().cloned().collect()
    }

    /// Handshake health for every *configured* agent, in `list_agents()` order - what the Agents
    /// surface reads. An agent this process has never contacted is `unknown` rather than absent, so
    /// the card has a state to render instead of a fabricated default.
    pub fn list_health(&self) -> Vec<AgentHealth> {
        self.known_agents().iter().map(|id| self.health.get(id)).collect()
    }

    pub fn can_resolve(&self, selector: &AgentSelector) -> bool {
        self.resolve(selector).is_ok()
    }

    pub fn resolve(&self, selector: &AgentSelector) -> Result<ResolvedAgent> {
        let id = match selector {
            AgentSelector::String(id) => id.clone(),
            AgentSelector::Id(by) => by.id.clone(),
            AgentSelector::Role(AgentSelectorRole { role }) => self.agent_for_role(role).ok_or_else(|| {
                OrreryError::new(ErrorCode::AgentNotFound, format!("no agent fills role '{role}'"))
                    .with_details(json!({ "role": role, "known": self.known_agents() }))
            })?,
        };
        let agent = self.agent(&id)?;
        let host = self.host(&agent.host_id)?;
        Ok(ResolvedAgent { agent, host })
    }

    fn agent_for_role(&self, role: &str) -> Option<String> {
        let configured = self.configured.borrow();
        let mapped = self.role_overrides.get(role).or_else(|| configured.roles.get(role));
        let filling = || {
            let agent = configured
                .agents
                .values()
                .find(|agent| agent.roles.iter().any(|own| own == role))?;
            Some(&agent.id)
        };
        // An empty id names nothing, as it does in the TypeScript.
        mapped.or_else(filling).filter(|id| !id.is_empty()).cloned()
    }
}

#[cfg(test)]
#[path = "registry_tests.rs"]
mod tests;
