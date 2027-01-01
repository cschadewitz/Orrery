//! Opens an agent's session with the driver its configuration names, after the refusals that hold
//! before anything starts. From `makeSessionFactory` in packages/cli/src/bootstrap.ts.

mod claude_sdk;
mod pre_tool_hook;

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use orrery_acp::claude_mode::ClaudeModePin;
use orrery_acp::tool_only::{ToolOnlyConditions, tool_only_refusal};
use orrery_acp::{open_acp_session, with_provider_guards};
use orrery_admission::configuration_generation::ConfigurationGenerations;
use orrery_base::{ErrorCode, Json, Logger, OrreryError, Result, json, node_path as path, process_env, system_clock};
use orrery_claude::adapter::ClaudeAdapterProgram;
use orrery_claude::launch::{claude_sdk_not_enabled, claude_sdk_requested};
use orrery_codex::codex_app_server::{
    CODEX_APP_SERVER_FLAG, CodexAppServerBoundary, codex_app_server_not_enabled, codex_app_server_refused,
    codex_app_server_requested,
};
use orrery_codex::codex_app_server_session::open_codex_app_server_session;
use orrery_contracts::agents::registry::AgentRegistry;
use orrery_contracts::agents::{
    AgentHost, AgentSession, OpenSession, OpenSessionOptions, ProtectedPaths, RelayLocalOnly, SessionLayer, SessionMeta,
};
use orrery_core::features::{FeatureContext, experimental_opt_ins, feature_enabled, feature_enabled_in};
use orrery_guards::claude_code_options::claude_code_session_meta;
use orrery_guards::codex_exec_gate_session::{
    CodexExecGateLayout, admit_codex_exec_gate_session, codex_exec_gate_requested,
};
use orrery_guards::native_tool_hook_session::{native_tool_hook_not_qualified, native_tool_hook_requested};
use orrery_guards::own_memory::{OwnMemoryLaunch, own_memory_launch};
use orrery_guards::peer_tools::ORRERY_PEERS_SERVER;
use orrery_guards::permissions::permission_policy_path;
use orrery_js::json::to_value;
use orrery_model::{AgentOwnMemoryMode, AgentOwnMemoryRecord, AgentSelector, AgentSpec, AgentType};
use orrery_run::orchestrator::{SessionFactory, SessionOrigin};
use orrery_store_format::store_format_carryover::HOOK_SESSION_DIR;
use tokio::sync::OnceCell;

use self::claude_sdk::ClaudeSdkRoute;
pub use self::claude_sdk::claude_adapter_program;
use crate::codex_app_server_factory::codex_app_server_session_options;
use crate::config_file::{LoadedConfig, orrery_protected_paths};

pub use pre_tool_hook::{HookInstall, IpcInventory, NATIVE_TOOL_HOOK_EXPERIMENTAL};

/// The experimental flag the Claude Agent SDK route sits behind.
const CLAUDE_SDK_FLAG: &str = "claude-agent-sdk";
const PEER_COLLABORATION_FLAG: &str = "peer-collaboration";
/// The experimental flag that turns the peer tools' stdio shim on (#1855).
const PEER_STDIO_SHIM_FLAG: &str = "peer-stdio-shim";

/// Where Orrery's own files are, which no agent may touch.
pub struct SessionLayout {
    config_dir: String,
    store_dir: String,
    config_file: Option<String>,
    /// The configuration this process started with, as JSON.
    config: Json,
}

impl SessionLayout {
    pub fn of(loaded: &LoadedConfig) -> Self {
        SessionLayout {
            config_dir: loaded.config_dir.clone(),
            store_dir: loaded.config.store_dir.clone(),
            config_file: loaded.config_file.clone(),
            config: to_value(&loaded.config),
        }
    }

    /// Left out of every store copy (backups, carryover, conversion): see [`HOOK_SESSION_DIR`].
    fn hook_session_dir(&self) -> String {
        let store = path::resolve(&[&self.config_dir, &self.store_dir]);
        path::join(&[&store, HOOK_SESSION_DIR])
    }

    /// Where a running Claude Code is recorded on the Claude Agent SDK route (#1953), for the next daemon to
    /// stop if this one crashes. With the hooks' own session files, which no agent may read and no copy of the
    /// store holds: a record means nothing on another machine or after a restore.
    pub fn claude_launches_dir(&self) -> String {
        path::join(&[&self.hook_session_dir(), "claude-launches"])
    }
}

pub struct OrrerySessions {
    layout: SessionLayout,
    /// Orrery's, for an agent that is told who starts it.
    version: String,
    permission_files: Vec<String>,
    protected_paths: ProtectedPaths,
    logger: Rc<dyn Logger>,
    generations: RefCell<Weak<ConfigurationGenerations>>,
    /// Opens an ACP agent's session, with its provider's launch checks and session guards (#709, #710,
    /// #711).
    guarded: OpenSession,
    hook: HookInstall,
    /// Settled once the telemetry spools of stopped processes are gone.
    swept: OnceCell<()>,
    /// `None`: nothing started this daemon that brings the SDK's Node process.
    claude: Option<ClaudeSdkRoute>,
}

impl OrrerySessions {
    /// `claude`: the Node process that holds the Claude Agent SDK, for the agents on its route.
    pub fn new(
        layout: SessionLayout,
        version: &str,
        logger: Rc<dyn Logger>,
        claude: Option<ClaudeAdapterProgram>,
    ) -> Self {
        let open: OpenSession = Rc::new(|options| Box::pin(open_acp_session(options)));
        Self::opening_with(layout, version, logger, claude, open)
    }

    /// [`OrrerySessions::new`], with `open` for the ACP client.
    pub fn opening_with(
        layout: SessionLayout,
        version: &str,
        logger: Rc<dyn Logger>,
        claude: Option<ClaudeAdapterProgram>,
        open: OpenSession,
    ) -> Self {
        OrrerySessions {
            guarded: with_provider_guards(open),
            hook: HookInstall::default(),
            swept: OnceCell::new(),
            claude: claude.map(|adapter| ClaudeSdkRoute::new(adapter, layout.claude_launches_dir())),
            permission_files: vec![permission_policy_path(&layout.config_dir)],
            protected_paths: orrery_protected_paths(
                &layout.config_dir,
                &layout.store_dir,
                layout.config_file.as_deref(),
            ),
            layout,
            version: version.to_owned(),
            logger,
            generations: RefCell::default(),
        }
    }

    /// This factory, with the pre-tool hook installed as `hook` says.
    pub fn installing(self, hook: HookInstall) -> Self {
        OrrerySessions { hook, ..self }
    }

    /// Experimental opt-ins are read from the active configuration at each open, once there is one.
    pub fn read_from(&self, generations: &Rc<ConfigurationGenerations>) {
        self.generations.replace(Rc::downgrade(generations));
    }

    fn opted_in(&self, flag: &str) -> bool {
        let active = self.generations.borrow().upgrade();
        let opt_ins = match &active {
            Some(generations) => experimental_opt_ins(&generations.effective_config()),
            None => experimental_opt_ins(&self.layout.config),
        };
        feature_enabled_in(
            flag,
            &FeatureContext {
                opt_ins: Some(&opt_ins),
                ..FeatureContext::default()
            },
        )
    }

    /// Whether this daemon offers the peer tools' stdio shim (#1855): only where the owner opted in to
    /// `peer-stdio-shim` and the experimental `peer-collaboration` flag is on too. The shim's session
    /// token is visible to the agent process (docs/peer-collaboration.md).
    fn peer_stdio_fallback(&self) -> bool {
        self.opted_in(PEER_COLLABORATION_FLAG) && self.opted_in(PEER_STDIO_SHIM_FLAG)
    }

    /// Refused before anything about the agent is looked up or started.
    fn refusal(&self, options: &OpenSessionOptions) -> Option<OrreryError> {
        let (agent, host) = (&options.agent, options.host.spec());
        let local = host.r#type() == "local";
        // A tool-only session (#1881): only the Claude Agent SDK route can take an agent's own tools
        // away (#1904), and only with the coordinator flag and that route's own experimental setting
        // on, on this machine.
        if options.own_tools_none {
            let conditions = ToolOnlyConditions {
                coordinator: feature_enabled("coordinator"),
                claude_sdk: self.opted_in(CLAUDE_SDK_FLAG),
                local,
            };
            if let Some(refused) = tool_only_refusal(agent, conditions) {
                return Some(refused);
            }
        }
        // The Codex app-server route is experimental and off by default (#1168).
        if codex_app_server_requested(agent) && !self.opted_in(CODEX_APP_SERVER_FLAG) {
            return Some(codex_app_server_not_enabled(&agent.id));
        }
        // It opens on Orrery's own machine; on an SSH host (#1166) it stays refused until the route is
        // qualified, and on any other host it is refused. Nothing falls back to ACP.
        if !local {
            let refused = match host.r#type() {
                "ssh" => codex_app_server_refused(agent, CodexAppServerBoundary::SessionFactory, None),
                _ => codex_app_server_refused(agent, CodexAppServerBoundary::NonLocalHost, Some(host)),
            };
            if refused.is_some() {
                return refused;
            }
        }
        // A read-only session runs the agent's own code review (#1176); only the Codex app-server
        // driver opens one, and every other route is refused rather than opened writable.
        if options.read_only && !codex_app_server_requested(agent) {
            return Some(not_supported(
                agent,
                "cannot run a code review step: only an agent with driver: codex-app-server runs one, read-only",
            ));
        }
        // The Claude Agent SDK route is experimental and off by default (#1132).
        let claude_sdk = claude_sdk_requested(agent);
        if claude_sdk && !self.opted_in(CLAUDE_SDK_FLAG) {
            return Some(claude_sdk_not_enabled(&agent.id));
        }
        // Only that route can fork a session (#1140) and runs Orrery roles as subagents (#1141).
        if options.fork.is_some() && !claude_sdk {
            return Some(not_supported(
                agent,
                "cannot fork a session: only an agent with driver: claude-agent-sdk can",
            ));
        }
        if options.subagents.as_ref().is_some_and(|roles| !roles.is_empty()) && !claude_sdk {
            return Some(not_supported(
                agent,
                "cannot run roles as subagents: only an agent with driver: claude-agent-sdk can",
            ));
        }
        None
    }

    /// The agent's own memory (#1399): set only with project memory on, and only in an agent Orrery starts
    /// itself.
    fn own_memory(&self, options: &OpenSessionOptions) -> Option<OwnMemoryLaunch> {
        let agent = &options.agent;
        if agent.r#type != AgentType::Acp || !feature_enabled("project-memory") {
            return None;
        }
        Some(own_memory_launch(
            agent,
            agent.own_memory.unwrap_or(AgentOwnMemoryMode::Off),
            options.host.spec().r#type() == "local",
            options.env.as_ref(),
            Some(&process_env().into_iter().collect()),
        ))
    }

    /// What every route gets: Orrery's own files, its peer tools where the agent can take them, and the
    /// variables that set the agent's own memory. Those go on the session's overrides, so Orrery's hook
    /// builds on them.
    fn bound(&self, options: OpenSessionOptions, memory: Option<&OwnMemoryLaunch>) -> OpenSessionOptions {
        // Orrery's peer tools (#376): served over the relay to any agent that offers MCP over ACP, not
        // only Claude's adapter, while the configured servers keep going to `session/new` as before. An
        // agent without MCP over ACP goes without them: its participant is then checkpoint-only.
        let relay_local_only = peers_offered(&options).then(|| RelayLocalOnly {
            servers: vec![ORRERY_PEERS_SERVER.to_owned()],
            agent: Rc::new(|_| true),
            stdio_fallback: self.peer_stdio_fallback(),
            stdio_fallback_confirm_ms: None,
        });
        // Off is a promise only when Codex's switch could be set; `on` promises nothing to keep out.
        let switched = memory.is_some_and(|memory| memory.env.contains_key("CODEX_CONFIG"));
        let off = options.agent.own_memory.unwrap_or(AgentOwnMemoryMode::Off) == AgentOwnMemoryMode::Off;
        let mut env = options.env;
        if let Some(memory) = memory.filter(|memory| !memory.env.is_empty()) {
            env.get_or_insert_default().extend(memory.env.clone());
        }
        OpenSessionOptions {
            env,
            relay_local_only: relay_local_only.or(options.relay_local_only),
            permission_files: Some(self.permission_files.clone()),
            protected_paths: Some(self.protected_paths.clone()),
            codex_own_memory_off: options.codex_own_memory_off || (switched && off),
            ..options
        }
    }

    /// The `session_meta` of an ACP session around `inner`: Claude Code's settings sources and sandbox
    /// (#1134) when the agent asks for them, then the switch of its own memory.
    fn session_meta(
        &self,
        agent: &AgentSpec,
        memory: Option<&OwnMemoryLaunch>,
        inner: Option<SessionMeta>,
    ) -> Result<Option<SessionMeta>> {
        let meta = claude_code_session_meta(
            &agent.id,
            agent.claude_code.as_ref(),
            Some(&self.protected_paths),
            inner,
        )?;
        Ok(match memory {
            Some(memory) => Some(memory.session_meta(meta)),
            None => meta,
        })
    }

    /// An ACP agent without Orrery's pre-tool hook.
    async fn open_acp(
        &self,
        options: OpenSessionOptions,
        memory: Option<OwnMemoryLaunch>,
    ) -> Result<Rc<dyn AgentSession>> {
        // Claude runs in Manual mode, where its calls reach Orrery's policy (see `claude_mode`).
        let mode_pin = ClaudeModePin::new();
        let mut options = self.bound(options, memory.as_ref());
        let meta = self.session_meta(&options.agent, memory.as_ref(), options.session_meta.take())?;
        options.session_meta = Some(mode_pin.session_meta(meta));
        let session = mode_pin.guard((self.guarded)(options).await?).await?;
        Ok(recorded(session, memory.as_ref()))
    }

    fn exec_gate_refusal(&self, options: &OpenSessionOptions) -> OrreryError {
        admit_codex_exec_gate_session(
            &options.agent.id,
            &CodexExecGateLayout {
                config_dir: self.layout.config_dir.clone(),
                store_dir: self.layout.store_dir.clone(),
                config_file: self.layout.config_file.clone(),
                workspace: options.cwd.clone(),
                additional_directories: options.additional_directories.clone().unwrap_or_default(),
            },
            None,
        )
    }

    async fn open_here(
        &self,
        options: OpenSessionOptions,
        origin: Option<SessionOrigin>,
    ) -> Result<Rc<dyn AgentSession>> {
        if let Some(refused) = self.refusal(&options) {
            return Err(refused);
        }
        let agent = &options.agent;
        let host = options.host.clone();
        let memory = self.own_memory(&options);
        if claude_sdk_requested(agent) {
            return self.open_claude_sdk(options, origin, memory.is_some()).await;
        }
        if codex_app_server_requested(agent) {
            // With the gate it is the exec gate route (#1171), admitted like the gate's ACP route:
            // refused, with every reason, until the closed executor has none left.
            if codex_exec_gate_requested(agent) {
                return Err(self.exec_gate_refusal(&options));
            }
            let logger = options.logger.as_ref().unwrap_or(&self.logger);
            logger.warn(
                "agent runs on the experimental Codex app-server driver, which is not qualified as a guard (#1165)",
                json!({ "agentId": agent.id }),
            );
            // A delegated run's prompts come from another daemon (#1187): the judge may advise on its
            // task.
            let delegated =
                options.judge_permission.is_some() && origin.is_some_and(|origin| origin.incoming.is_some());
            let mut opened = codex_app_server_session_options(&self.bound(options, memory.as_ref()), &self.version)?;
            opened.delegated_prompts = delegated;
            return open_codex_app_server_session(opened).await;
        }
        // Orrery's gate in Codex's executor path (#1026): its own route, which refuses every session
        // for now, with the reasons. Nothing falls back to the hook or to no gate.
        if codex_exec_gate_requested(agent) {
            if native_tool_hook_requested(agent) {
                return Err(not_supported(
                    agent,
                    "has both codexExecGate and nativeToolHook; they are separate routes, and an agent takes one of \
                     them.",
                ));
            }
            if let Some(refused) = elsewhere(
                agent,
                &*host,
                "codexExecGate",
                "; the gate route applies only to agents on Orrery's own machine. Remove codexExecGate to run it \
                 without the gate.",
            ) {
                return Err(refused);
            }
            return Err(self.exec_gate_refusal(&options));
        }
        if !native_tool_hook_requested(agent) {
            return self.open_acp(options, memory).await;
        }
        // Orrery's pre-tool hook (#704, #705). `on` waits for a guard-qualified hook; only the explicit
        // `experimental` installs this one.
        if let Some(refused) = native_tool_hook_not_qualified(agent) {
            return Err(refused);
        }
        self.sweep().await;
        // The hook runs where the agent does; Orrery installs it only on its own host.
        if let Some(refused) = elsewhere(
            agent,
            &*host,
            "nativeToolHook",
            ", where Orrery cannot install its hook. Orrery refuses the session rather than run it unguarded; remove \
             nativeToolHook to run it without the hook.",
        ) {
            return Err(refused);
        }
        self.open_hooked(options, memory, origin.and_then(|origin| origin.signal))
            .await
    }
}

/// Whether the session is offered Orrery's peer tools (#376) beside what its caller relays itself.
fn peers_offered(options: &OpenSessionOptions) -> bool {
    feature_enabled(PEER_COLLABORATION_FLAG)
        && options.relay_mcp_servers.is_none()
        && options
            .local_mcp_servers
            .iter()
            .flatten()
            .any(|server| server.name() == ORRERY_PEERS_SERVER)
}

/// The session with what was done about the agent's own memory (#1399), which the engine records.
fn recorded(session: Rc<dyn AgentSession>, memory: Option<&OwnMemoryLaunch>) -> Rc<dyn AgentSession> {
    match memory {
        Some(memory) => Rc::new(Recorded {
            session,
            own_memory: memory.record(),
        }),
        None => session,
    }
}

struct Recorded {
    session: Rc<dyn AgentSession>,
    own_memory: AgentOwnMemoryRecord,
}

impl SessionLayer for Recorded {
    fn inner(&self) -> &Rc<dyn AgentSession> {
        &self.session
    }
    fn own_memory(&self) -> Option<&AgentOwnMemoryRecord> {
        Some(&self.own_memory)
    }
}

fn not_supported(agent: &AgentSpec, why: &str) -> OrreryError {
    OrreryError::new(ErrorCode::NotSupported, format!("agent {} {why}", agent.id))
        .with_details(json!({ "agentId": agent.id }))
}

/// The refusal of `setting: experimental` for an agent that does not run on Orrery's own machine.
fn elsewhere(agent: &AgentSpec, host: &dyn AgentHost, setting: &str, why: &str) -> Option<OrreryError> {
    let host = host.spec();
    if host.r#type() == "local" {
        return None;
    }
    let message = format!(
        "agent {} has {setting}: experimental, but it runs on {} host {}{why}",
        agent.id,
        host.r#type(),
        host.id()
    );
    Some(
        OrreryError::new(ErrorCode::NotSupported, message)
            .with_details(json!({ "agentId": agent.id, "host": host.id() })),
    )
}

#[async_trait(?Send)]
impl SessionFactory for OrrerySessions {
    async fn open(&self, options: OpenSessionOptions, origin: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        self.open_here(options, origin).await
    }
}

/// Standing grants are the workspace's: every session opens under the rules of its agent as the agent is
/// configured now.
pub struct StandingGrants {
    pub agents: Rc<AgentRegistry>,
    pub sessions: Rc<dyn SessionFactory>,
}

#[async_trait(?Send)]
impl SessionFactory for StandingGrants {
    async fn open(
        &self,
        mut options: OpenSessionOptions,
        origin: Option<SessionOrigin>,
    ) -> Result<Rc<dyn AgentSession>> {
        let configured = self.agents.resolve(&AgentSelector::String(options.agent.id.clone()))?;
        options.agent.permissions = configured.agent.permissions.clone();
        self.sessions.open(options, origin).await
    }
}

#[cfg(test)]
// Some of them are for Unix alone, and what only they use is then not used elsewhere.
#[cfg_attr(not(unix), allow(dead_code, unused_imports))]
mod tests;
