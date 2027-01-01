//! The coordinator's host session (#1881; incubating flag `coordinator`, ADR 0014): one agent
//! session for one thread, opened through the same [`SessionFactory`] the engine uses, so every
//! guard, secret rule and host check of a step's open applies to it.
//!
//! What makes it the coordinator's and not a step's:
//!
//! - **No tools of its own, by capability.** The open asks for `own_tools_none`, which a route that
//!   cannot take the agent's own tools away refuses before anything starts, and the session that
//!   opens must say it took them away (`AgentSession::own_tools_none`); one that does not is closed
//!   and refused. The deny-all profile below is a floor under that, never the proof of it: a policy
//!   decides only the calls a route shows it. The one route that qualifies is the Claude Agent SDK's
//!   (#1904), with the `coordinator` flag and that route's experimental setting on.
//! - **Deny-all profile.** The agent is opened with a policy that denies every call it asks about,
//!   without its own MCP servers or catalog capabilities, no secrets beyond its own login, no judge,
//!   and nobody to ask.
//! - **Scratch directory.** Its working directory is an empty directory of its own under the store,
//!   never a repository. Only an agent on this daemon's own machine is opened, where that directory is.
//! - **Reserved slot.** It takes a `coordinator` slot (`SessionSlots::reserve`), outside
//!   `limits.maxAgentSessions` and every agent and host cap, bounded by `coordinator.maxLiveSessions`.
//!   The slot is returned once the agent's process is confirmed gone. A caller may take the slot first
//!   (`reserve`) and open with it, so a turn that must not start without a session asks before.
//! - **Resume.** A thread's earlier session id is asked for again (`resume_session_id`); whether the
//!   route loaded it or opened a fresh session is reported, so the service primes a fresh one from
//!   the journal.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::{ErrorCode, Logger, OrreryError, Promise, Result, finish, json, node_path};
use orrery_contracts::agents::{
    AgentHost, AgentRegistry, AgentSession, AgentSpec, OpenSessionOptions, SessionContinuityMode, startup_termination,
};
use orrery_engine::session_slots::{ReservedSlotClass, ReservedSlotRequest, SessionSlot, SessionSlots};
use orrery_model::{PermissionDecision, PermissionPolicy};
use orrery_run::orchestrator::SessionFactory;
use orrery_sys::fs;

use crate::transport::{CoordinatorToolTransport, GatewaySessionBinding, ToolTransportAttachment};

/// The `coordinator:` config section as the host reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoordinatorHostConfig {
    pub agent: Option<String>,
    pub max_live_sessions: i64,
    pub idle_close_minutes: i64,
}

pub struct CoordinatorHostOptions {
    /// The engine's session factory.
    pub session_factory: Rc<dyn SessionFactory>,
    /// The agents and hosts of the active configuration.
    pub agents: Rc<dyn Fn() -> Rc<AgentRegistry>>,
    /// The daemon's session slots.
    pub slots: SessionSlots,
    /// Each thread's scratch directory is `<scratch_root>/<thread_id>`.
    pub scratch_root: String,
    pub transport: Rc<dyn CoordinatorToolTransport>,
    pub logger: Option<Rc<dyn Logger>>,
}

/// A session open for one thread.
#[derive(Clone)]
pub struct HostedSession(Rc<Hosted>);

struct Hosted {
    session: Rc<dyn AgentSession>,
    continuity: SessionContinuityMode,
    attachment: ToolTransportAttachment,
    slot: SessionSlot,
    logger: Option<Rc<dyn Logger>>,
    closing: RefCell<Option<Promise<()>>>,
}

impl HostedSession {
    pub fn session(&self) -> &Rc<dyn AgentSession> {
        &self.0.session
    }

    /// Whether the route loaded the thread's earlier session or opened a fresh one.
    pub fn continuity(&self) -> SessionContinuityMode {
        self.0.continuity
    }

    /// Close the session, stop its tools and return its slot once its process is gone. Idempotent.
    pub fn close(&self) -> Promise<()> {
        if let Some(closing) = &*self.0.closing.borrow() {
            return closing.clone();
        }
        self.0.attachment.detach();
        self.0.slot.closing();
        let closing = Promise::spawn(release(
            self.0.session.clone(),
            self.0.slot.clone(),
            self.0.logger.clone(),
        ));
        *self.0.closing.borrow_mut() = Some(closing.clone());
        closing
    }

    pub fn same_as(&self, other: &HostedSession) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

/// The configured agent, where it runs, and the coordinator slot held for its session.
pub struct ReservedSession {
    spec: Rc<AgentSpec>,
    host: Rc<dyn AgentHost>,
    slot: SessionSlot,
}

impl ReservedSession {
    /// Give the slot back: no session is opened in it.
    pub fn release(self) {
        self.slot.release();
    }
}

/// `details.reason` when every coordinator slot is held.
pub const COORDINATOR_NO_SLOT: &str = "no-coordinator-slot";

/// The agent as the coordinator opens it: denied every call it asks about, with nothing extra.
pub fn tool_only_profile(spec: &AgentSpec) -> AgentSpec {
    AgentSpec {
        capabilities: None,
        permissions: PermissionPolicy {
            default: Some(PermissionDecision::Deny),
            rules: Vec::new(),
        },
        mcp_servers: Vec::new(),
        ..spec.clone()
    }
}

pub struct CoordinatorHost {
    options: CoordinatorHostOptions,
}

impl CoordinatorHost {
    pub fn new(options: CoordinatorHostOptions) -> Self {
        CoordinatorHost { options }
    }

    /// Hold a slot for a session of `config.agent`, or say why there is none ([`COORDINATOR_NO_SLOT`] when
    /// every slot is held). `open` takes what this answers; one that is not opened is released.
    pub fn reserve(&self, config: &CoordinatorHostConfig) -> Result<ReservedSession> {
        let Some(agent_id) = &config.agent else {
            return Err(refused(
                ErrorCode::NotSupported,
                "no coordinator agent is configured (coordinator.agent)",
                "no-coordinator-agent",
            ));
        };
        let registry = (self.options.agents)();
        let Some(spec) = registry.list_agents().into_iter().find(|agent| agent.id == *agent_id) else {
            return Err(refused(
                ErrorCode::ConfigInvalid,
                &format!("coordinator.agent names {agent_id}, which is not in agents[]"),
                "no-coordinator-agent",
            ));
        };
        let host = registry.host(&spec.host_id)?;
        if host.spec().r#type() != "local" {
            return Err(refused(
                ErrorCode::NotSupported,
                &format!(
                    "agent {agent_id} runs on host {}; the coordinator's scratch directory is on this daemon's machine, so its agent must be too",
                    spec.host_id
                ),
                "coordinator-agent-not-local",
            ));
        }
        let slot = self.options.slots.reserve(ReservedSlotRequest {
            class: ReservedSlotClass::Coordinator,
            agent_id: agent_id.clone(),
            host_id: spec.host_id.clone(),
            max: config.max_live_sessions,
        });
        let Some(slot) = slot else {
            return Err(refused(
                ErrorCode::RunState,
                &format!(
                    "every coordinator session slot is in use (coordinator.maxLiveSessions: {})",
                    config.max_live_sessions
                ),
                COORDINATOR_NO_SLOT,
            ));
        };
        Ok(ReservedSession { spec, host, slot })
    }

    /// Open `config.agent` for `thread_id`, its tools reaching `binding`, in `reserved` when given.
    pub async fn open(
        &self,
        thread_id: &str,
        config: &CoordinatorHostConfig,
        binding: Rc<dyn GatewaySessionBinding>,
        resume_session_id: Option<String>,
        reserved: Option<ReservedSession>,
    ) -> Result<HostedSession> {
        let reserved = reserved.map_or_else(|| self.reserve(config), Ok)?;
        let ReservedSession { spec, host, slot } = reserved;
        let opening = Opening {
            session_factory: self.options.session_factory.clone(),
            transport: self.options.transport.clone(),
            logger: self.options.logger.clone(),
            cwd: node_path::join(&[&self.options.scratch_root, thread_id]),
            host,
            spec,
            slot,
            binding,
            resume_session_id,
        };
        // It outlives a caller that stopped waiting: what opened must still return its slot.
        finish(opening.run()).await
    }
}

fn refused(code: ErrorCode, message: &str, reason: &str) -> OrreryError {
    OrreryError::new(code, message).with_details(json!({ "reason": reason }))
}

struct Opening {
    session_factory: Rc<dyn SessionFactory>,
    transport: Rc<dyn CoordinatorToolTransport>,
    logger: Option<Rc<dyn Logger>>,
    cwd: String,
    host: Rc<dyn AgentHost>,
    spec: Rc<AgentSpec>,
    slot: SessionSlot,
    binding: Rc<dyn GatewaySessionBinding>,
    resume_session_id: Option<String>,
}

impl Opening {
    async fn run(self) -> Result<HostedSession> {
        if let Err(error) = fs::mkdir_all_mode(&self.cwd, 0o700).await {
            self.slot.release();
            return Err(error.into());
        }
        let attachment = match self.transport.attach(self.binding.clone()).await {
            Ok(attachment) => attachment,
            Err(error) => {
                self.return_slot(&error);
                return Err(error);
            }
        };
        let continuity = Rc::new(Cell::new(SessionContinuityMode::Fresh));
        let mut options = OpenSessionOptions::new(self.host.clone(), tool_only_profile(&self.spec), self.cwd.clone());
        options.own_tools_none = true;
        options.local_mcp_servers = Some(attachment.local_mcp_servers.clone());
        options.logger = self.logger.clone();
        // Nobody is asked: every call the agent asks about is denied.
        options.ask_permission = Some(Rc::new(|_, _, _| Box::pin(async { Ok(None) })));
        options.resume_session_id = self.resume_session_id.clone();
        options.on_session_continuity = Some({
            let continuity = continuity.clone();
            Rc::new(move |state| continuity.set(state.mode))
        });
        let session = match self.session_factory.open(options, None).await {
            Ok(session) => session,
            Err(error) => {
                attachment.detach();
                self.return_slot(&error);
                return Err(error);
            }
        };
        if !session.own_tools_none() {
            // The route opened it anyway: it keeps its own tools, and a policy over them is no proof.
            release(session, self.slot, self.logger).await;
            attachment.detach();
            let agent_id = &self.spec.id;
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                format!("agent {agent_id}'s session keeps tools of its own, so it cannot host the coordinator; it was closed"),
            )
            .with_details(json!({ "reason": "tool-only-unavailable", "agentId": agent_id })));
        }
        Ok(HostedSession(Rc::new(Hosted {
            session,
            continuity: continuity.get(),
            attachment,
            slot: self.slot,
            logger: self.logger,
            closing: RefCell::default(),
        })))
    }

    /// A session that opened returns its slot through [`release`], once its process is gone; a
    /// failed open that spawned one returns it once that process has exited.
    fn return_slot(&self, error: &OrreryError) {
        let Some(exited) = startup_termination(error) else {
            self.slot.release();
            return;
        };
        let slot = self.slot.clone();
        orrery_base::spawn(async move {
            match exited.await {
                Ok(()) => slot.release(),
                Err(_) => slot.unconfirmed(),
            }
        });
    }
}

/// Close `session` and return `slot` once its process is confirmed gone; keep it held if not.
async fn release(session: Rc<dyn AgentSession>, slot: SessionSlot, logger: Option<Rc<dyn Logger>>) {
    slot.closing();
    if let Err(error) = session.close().await
        && let Some(logger) = &logger
    {
        logger.warn(
            "coordinator session close failed",
            json!({ "error": error.to_js_string() }),
        );
    }
    let exited = match session.terminated() {
        Some(terminated) => terminated.await,
        None => Ok(()),
    };
    match exited {
        Ok(()) => slot.release(),
        Err(_) => slot.unconfirmed(),
    }
}
