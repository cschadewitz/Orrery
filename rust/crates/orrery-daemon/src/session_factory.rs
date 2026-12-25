//! Opens an agent's session with the driver its configuration names, after the refusals that hold
//! before anything starts. From `makeSessionFactory` in packages/cli/src/bootstrap.ts.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use orrery_acp::tool_only::{ToolOnlyConditions, tool_only_refusal};
use orrery_admission::configuration_generation::ConfigurationGenerations;
use orrery_base::{ErrorCode, Json, Logger, OrreryError, Result, json};
use orrery_claude::launch::{claude_sdk_not_enabled, claude_sdk_requested};
use orrery_codex::codex_app_server::{
    CODEX_APP_SERVER_FLAG, CodexAppServerBoundary, codex_app_server_not_enabled, codex_app_server_refused,
    codex_app_server_requested,
};
use orrery_codex::codex_app_server_session::open_codex_app_server_session;
use orrery_contracts::agents::registry::AgentRegistry;
use orrery_contracts::agents::{AgentHost, AgentSession, OpenSessionOptions, ProtectedPaths, RelayLocalOnly};
use orrery_core::features::{FeatureContext, experimental_opt_ins, feature_enabled, feature_enabled_in};
use orrery_guards::codex_exec_gate_session::{
    CodexExecGateLayout, admit_codex_exec_gate_session, codex_exec_gate_requested,
};
use orrery_guards::native_tool_hook_session::{native_tool_hook_not_qualified, native_tool_hook_requested};
use orrery_guards::peer_tools::ORRERY_PEERS_SERVER;
use orrery_guards::permissions::permission_policy_path;
use orrery_js::json::to_value;
use orrery_model::{AgentSelector, AgentSpec, AgentType};
use orrery_run::orchestrator::{SessionFactory, SessionOrigin};

use crate::codex_app_server_factory::codex_app_server_session_options;
use crate::config_file::{LoadedConfig, orrery_protected_paths};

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
}

pub struct OrrerySessions {
    layout: SessionLayout,
    /// Orrery's, for an agent that is told who starts it.
    version: String,
    permission_files: Vec<String>,
    protected_paths: ProtectedPaths,
    logger: Rc<dyn Logger>,
    generations: RefCell<Weak<ConfigurationGenerations>>,
}

impl OrrerySessions {
    pub fn new(layout: SessionLayout, version: &str, logger: Rc<dyn Logger>) -> Self {
        OrrerySessions {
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

    /// What every route gets: Orrery's own files, and its peer tools where the agent can take them.
    fn bound(&self, options: OpenSessionOptions) -> OpenSessionOptions {
        // Orrery's peer tools (#376): served over the relay to any agent that offers MCP over ACP, not
        // only Claude's adapter, while the configured servers keep going to `session/new` as before. An
        // agent without MCP over ACP goes without them: its participant is then checkpoint-only.
        let peers_offered = feature_enabled(PEER_COLLABORATION_FLAG)
            && options.relay_mcp_servers.is_none()
            && options
                .local_mcp_servers
                .iter()
                .flatten()
                .any(|server| server.name() == ORRERY_PEERS_SERVER);
        let relay_local_only = peers_offered.then(|| RelayLocalOnly {
            servers: vec![ORRERY_PEERS_SERVER.to_owned()],
            agent: Rc::new(|_| true),
            stdio_fallback: self.peer_stdio_fallback(),
            stdio_fallback_confirm_ms: None,
        });
        OpenSessionOptions {
            relay_local_only: relay_local_only.or(options.relay_local_only),
            permission_files: Some(self.permission_files.clone()),
            protected_paths: Some(self.protected_paths.clone()),
            ..options
        }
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
        if feature_enabled("project-memory") && agent.r#type == AgentType::Acp {
            todo!("CLAUDE: own_memory_launch and the memory record of the session");
        }
        if claude_sdk_requested(agent) {
            todo!("CLAUDE: the Claude Agent SDK route");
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
            let mut opened = codex_app_server_session_options(&self.bound(options), &self.version)?;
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
            // A provider that decides its own tool calls would not ask Orrery without these.
            let _options = self.bound(options);
            todo!("ACP: open_acp_session within with_provider_guards, claude_mode_pin and the claudeCode settings");
        }
        // Orrery's pre-tool hook (#704, #705). `on` waits for a guard-qualified hook; only the explicit
        // `experimental` installs this one.
        if let Some(refused) = native_tool_hook_not_qualified(agent) {
            return Err(refused);
        }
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
        todo!("GUARDS: native_tool_hook_session");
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
