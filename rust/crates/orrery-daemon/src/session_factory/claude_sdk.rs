//! Claude through the Claude Agent SDK (#1118): the person's own `claude` and login, checked before
//! anything starts, then a session over one streaming `query()` (#1120), which a Node process beside the
//! daemon holds.

use std::path::Path;

use orrery_claude::adapter::ClaudeAdapterProgram;
use orrery_claude::attestation::require_verified_claude_sdk_install;
use orrery_claude::launch::{ClaudeSdkDeliveredSecrets, ClaudeSdkPreflightOptions, claude_sdk_preflight};
use orrery_claude::launches::stop_left_claude_code;
use orrery_claude::prewarm::{ClaudeSdkSparePool, ClaudeSdkSparePoolOptions};
use orrery_claude::remote::{
    CLAUDE_SDK_REMOTE_HEARTBEAT, ClaudeSdkSshPreflightOptions, claude_sdk_ssh_launch, claude_sdk_ssh_preflight,
};
use orrery_claude::secrets::claude_sdk_secrets;
use orrery_claude::session::{
    ClaudeSdkSessionAttestation, ClaudeSdkSessionOptions, ClaudeSdkSpares, claude_sdk_ssh_from_windows_unsupported,
    open_claude_sdk_session,
};
use orrery_claude::tool_only::ClaudeSdkToolOnly;
use orrery_guards::secrets::redact_error;
use orrery_mcp::in_process_memory_server;
use orrery_model::{
    AgentDiagnosticsToolCalls, AgentSpecClaudeCodeFileCheckpoints, AgentSpecClaudeCodeRead, AgentSpecNativeToolHook,
};
use orrery_run::orchestrator::Incoming;

use super::*;
use crate::claude_sdk_fallback_offer::claude_sdk_fallback_offer_setting;
use crate::launch::CliHost;

/// The process that holds the SDK, and the prewarmed Claude Code processes of the agents that ask for
/// them (#1143), kept for the daemon's life and ended with it.
pub(super) struct ClaudeSdkRoute {
    adapter: ClaudeAdapterProgram,
    spares: ClaudeSdkSparePool,
    /// Where a running Claude Code is recorded.
    launches_dir: String,
    /// Settled once what a crashed Orrery process left is stopped.
    left_stopped: OnceCell<()>,
}

impl ClaudeSdkRoute {
    pub fn new(adapter: ClaudeAdapterProgram, launches_dir: String) -> Self {
        let spares = ClaudeSdkSparePoolOptions {
            launches_dir: Some(launches_dir.clone()),
            ..ClaudeSdkSparePoolOptions::new(adapter.clone())
        };
        ClaudeSdkRoute {
            spares: ClaudeSdkSparePool::new(spares),
            adapter,
            launches_dir,
            left_stopped: OnceCell::new(),
        }
    }
}

/// The adapter that came with the CLI: beside its one-file bundle, or in the checkout that runs it, built
/// where the CLI runs built. Node strips the types of its source.
pub fn claude_adapter_program(host: &CliHost) -> ClaudeAdapterProgram {
    let at = |parts: &[&str]| path::join(&[&[host.assets.as_str()], parts].concat());
    let bundled = at(&["claude-sdk-adapter.mjs"]);
    let script = if Path::new(&bundled).exists() {
        bundled
    } else if Path::new(&host.cli).starts_with(at(&["packages", "cli", "dist"])) {
        at(&["packages", "agents", "dist", "claude-sdk-adapter.js"])
    } else {
        at(&["packages", "agents", "src", "claude-sdk-adapter.ts"])
    };
    ClaudeAdapterProgram {
        program: host.node.clone(),
        args: vec![script],
        env: Vec::new(),
    }
}

impl OrrerySessions {
    /// `own_memory`: whether project memory switches the agent's own (#1399).
    pub(super) async fn open_claude_sdk(
        &self,
        options: OpenSessionOptions,
        origin: Option<SessionOrigin>,
        own_memory: bool,
    ) -> Result<Rc<dyn AgentSession>> {
        let agent = &options.agent;
        let host = &options.host;
        let host_type = host.spec().r#type();
        // Orrery's own machine, or an SSH host where only `claude` runs (#1130): the SDK and the
        // permission bridge stay here.
        let ssh = host.ssh_transport();
        if host_type != "local" && ssh.is_none() {
            return Err(on_host(
                agent,
                &**host,
                format!(
                    "agent {} has driver: claude-agent-sdk, but it runs on {host_type} host {}; the Claude Agent SDK \
                     driver runs on Orrery's own machine or an SSH host.",
                    agent.id,
                    host.spec().id()
                ),
            ));
        }
        let hooked = agent.native_tool_hook == Some(AgentSpecNativeToolHook::Experimental);
        if ssh.is_some() {
            // The pinned image is attested only on Orrery's own machine, as on the ACP route.
            if hooked {
                return Err(on_host(
                    agent,
                    &**host,
                    format!(
                        "agent {} has nativeToolHook: experimental, which Orrery applies only to agents on its own \
                         machine; it runs on ssh host {}. Remove nativeToolHook to run it there.",
                        agent.id,
                        host.id()
                    ),
                ));
            }
            // Refused before anything runs: an SSH host from a Windows daemon is not tested yet (#1803).
            if cfg!(windows) {
                return Err(claude_sdk_ssh_from_windows_unsupported(&agent.id, host.id()));
            }
        }
        // Orrery's hook runs in process on this route (#1123); `on` waits for a qualified hook here too.
        if let Some(unqualified) = native_tool_hook_not_qualified(agent) {
            return Err(unqualified);
        }
        let Some(claude) = &self.claude else {
            return Err(not_supported(
                agent,
                "has driver: claude-agent-sdk, whose Node process comes with 'orrery serve'; this daemon was started \
                 without it",
            ));
        };
        // Secret references (#1126) are planned, checked and read as on the ACP route, then given to
        // Claude only in the variables the agent's env names; the values are redacted from everything
        // after this, the run's events included.
        let secrets = claude_sdk_secrets(
            &**host,
            agent,
            options.secrets.as_ref(),
            options.authorize_secret_use.as_ref(),
            options.secret_delivery.clone(),
        )
        .await?;
        if let Some(tell) = options.on_secret_values.as_ref().filter(|_| !secrets.values.is_empty()) {
            tell(&secrets.values);
        }
        // Skills reach a session as embedded prompt context, which this route does not take yet: a step
        // that delivers skills is refused rather than run without them.
        if let Some(refusal) = &options.require_embedded_context {
            return Err(refusal());
        }
        let signal = origin.as_ref().and_then(|origin| origin.signal.clone());
        let orrery_env = options.env.clone().unwrap_or_default();
        let preflight = match &ssh {
            // Asked on that machine, with its own Claude Code and sign-in.
            Some(ssh) => {
                claude_sdk_ssh_preflight(ClaudeSdkSshPreflightOptions {
                    orrery_env,
                    withheld_env: secrets.withheld.clone(),
                    signal: signal.clone(),
                    ..ClaudeSdkSshPreflightOptions::new(ssh.clone(), agent, options.cwd.clone())
                })
                .await
            }
            None => {
                claude_sdk_preflight(ClaudeSdkPreflightOptions {
                    orrery_env,
                    secrets: ClaudeSdkDeliveredSecrets {
                        env: secrets.env.clone(),
                        withheld: secrets.withheld.clone(),
                    },
                    signal: signal.clone(),
                    // With the hook opted into, the file is checked against the pins before anything is
                    // run, and what runs is Orrery's own copy of the bytes it checked (#1124).
                    verify_install: hooked.then(|| require_verified_claude_sdk_install(&agent.id, None, None)),
                    ..ClaudeSdkPreflightOptions::new(agent, options.cwd.clone())
                })
                .await
            }
        }
        .map_err(|error| redact_error(error, &secrets.values))?;

        let claude_code = agent.claude_code.clone().unwrap_or_default();
        let prewarm = claude_code.prewarm.unwrap_or(0);
        if let Some(logger) = options.logger.as_ref().filter(|_| ssh.is_some() && prewarm > 0) {
            logger.warn(
                "claudeCode.prewarm has no effect on an SSH host; this session starts cold",
                json!({ "agentId": agent.id }),
            );
        }
        // Asked last, immediately before Claude starts and is handed its servers (#337, #1125).
        if let Some(authorize) = &options.authorize_capability_delivery {
            authorize().await?;
        }

        let tool_only = options.own_tools_none;
        let local_servers = options.local_mcp_servers.clone().unwrap_or_default();
        let mut o = ClaudeSdkSessionOptions::new(
            claude.adapter.clone(),
            agent.clone(),
            host.id(),
            options.cwd.clone(),
            preflight,
        );
        // Orrery's peer tools (#376), in process on this route, local or SSH host alike.
        if peers_offered(&options) {
            o.peer_tools = local_servers
                .iter()
                .find(|server| server.name() == ORRERY_PEERS_SERVER)
                .cloned();
        }
        // The project memory tools (#1815) the owner opted in to, in process like the peer tools.
        if !tool_only {
            let configured = agent.mcp_servers.iter().map(|server| server.name.as_str());
            o.memory_tools = in_process_memory_server(&local_servers, configured);
        }
        // In-turn steering (#1854), only for a node that opted in: it costs the session a spare.
        o.live_steer = feature_enabled(PEER_COLLABORATION_FLAG) && options.live_steer;
        o.protected_paths = Some(self.protected_paths.clone());
        o.permission_files = self.permission_files.clone();
        o.ask_permission = options.ask_permission;
        // Claude's questions go to a person, as an agent's form does on the ACP route (#1135).
        o.ask_elicitation = options.ask_elicitation;
        o.on_permission = options.on_permission;
        // The owner's `tool.pre` and `permission.request` hooks (#1939), when the engine was given any.
        o.tool_hooks = options.tool_hooks;
        // The plain-language rule judge the daemon prepared for this session (#701, #1146); it also judges
        // the reads Orrery performs itself (#1148).
        if options.judge_permission.is_some() {
            o.judge_permission = options.judge_permission;
            o.judge_kinds = options.judge_kinds.unwrap_or_default();
            // A delegated run's prompts come from another daemon (#1152).
            o.incoming_prompts = origin
                .and_then(|origin| origin.incoming)
                .map(|incoming| match incoming {
                    Incoming::Delegation => "delegation",
                });
        }
        // The agent's own memory (#1399) is switched in the same settings layer as on the ACP route, and
        // the session records it (#1585). Not in a tool-only session (#1904): Claude Code would keep its
        // memory with tools it does not have.
        o.own_memory = (own_memory && !tool_only).then(|| agent.own_memory.unwrap_or(AgentOwnMemoryMode::Off));
        // Claude Code's offers to retry a flagged turn on another model (#1135): off unless the agent's
        // setting, or a person's answer the first time one comes, turns them on.
        o.model_fallback_offer = Some(claude_sdk_fallback_offer_setting(
            &agent.id,
            claude_code.model_fallback_offer,
            &path::resolve(&[&self.layout.config_dir, &self.layout.store_dir]),
            system_clock(),
        ));
        // Copies of the files Claude's edit tools change, for an operator's restore (#1139). A tool-only
        // session has no edit tools to copy for.
        o.file_checkpoints = !tool_only && claude_code.file_checkpoints == Some(AgentSpecClaudeCodeFileCheckpoints::On);
        // A typed step result (#1137): Claude Code takes the schema only when it starts.
        o.output_schema = options.output_schema;
        o.resume_session_id = options.resume_session_id;
        o.require_context_recovery = options.require_context_recovery;
        o.fork = options.fork;
        o.subagents = options.subagents.unwrap_or_default();
        o.on_session_continuity = options.on_session_continuity;
        o.signal = signal.unwrap_or(o.signal);
        o.logger = options.logger.unwrap_or(o.logger);
        o.clock = options.clock.unwrap_or(o.clock);
        o.cancel_grace_ms = options.cancel_grace_ms;
        o.additional_directories = options.additional_directories.unwrap_or_default();
        o.secret_values = secrets.values;
        // Orrery runs the agent's MCP servers itself and serves them to Claude in process (#1125).
        o.host = Some(host.clone());
        // Orrery reads Claude's files itself when the agent says so (#1142), recorded as on the ACP route.
        o.orrery_read = !tool_only && claude_code.read == Some(AgentSpecClaudeCodeRead::Orrery);
        o.record_fs_operation = options.record_fs_operation;
        o.mcp_servers = secrets.mcp_servers;
        // The in-process hook's lines (#1123), stored by the engine as a native hook's are.
        o.tool_call_telemetry = agent
            .diagnostics
            .as_ref()
            .is_some_and(|diagnostics| diagnostics.tool_calls == AgentDiagnosticsToolCalls::Keep);
        // The Claude Code Orrery started, attested from its own side (#1124): with the hook opted into
        // (`experimental`) an unverified one is refused; otherwise it is logged.
        o.runtime_attestation = ClaudeSdkSessionAttestation {
            required: hooked,
            ..ClaudeSdkSessionAttestation::default()
        };
        // Spare Claude Code processes (#1143), opt-in per agent; never on an SSH host or tool-only.
        o.spares = (ssh.is_none() && !tool_only && prewarm > 0).then(|| ClaudeSdkSpares {
            pool: claude.spares.clone(),
            count: prewarm,
        });
        // On an SSH host, `claude` is started there over the host's SSH configuration (#1130).
        o.remote =
            ssh.map(|ssh| claude_sdk_ssh_launch(ssh, &agent.id, secrets.withheld.clone(), CLAUDE_SDK_REMOTE_HEARTBEAT));
        o.withheld_env = secrets.withheld;
        // A tool-only session (#1904): Claude Code with no built-in tools, and the caller's in-process
        // servers as its only ones. No credential is in its environment: the servers are answered in this
        // process.
        o.tool_only = tool_only.then_some(ClaudeSdkToolOnly { servers: local_servers });
        o.launches_dir = Some(claude.launches_dir.clone());
        // What a crashed Orrery process left (#1953): `orrery serve` looks at its start, and here the first
        // session does for whatever opens sessions without it.
        let logger = o.logger.clone();
        let stop_left = || async {
            stop_left_claude_code(&claude.launches_dir, logger).await;
        };
        claude.left_stopped.get_or_init(stop_left).await;
        open_claude_sdk_session(o).await
    }
}

/// A refusal of `agent` because of the host it runs on.
fn on_host(agent: &AgentSpec, host: &dyn AgentHost, message: String) -> OrreryError {
    OrreryError::new(ErrorCode::NotSupported, message)
        .with_details(json!({ "agentId": agent.id, "host": host.spec().id() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapter(assets: &str, cli: &str) -> String {
        let host = CliHost {
            node: "/node".to_owned(),
            node_args: vec!["--import".to_owned(), "tsx".to_owned()],
            cli: cli.to_owned(),
            plugin_host: String::new(),
            assets: assets.to_owned(),
            version: "1.0.0".to_owned(),
            owned_fs_addon: None,
        };
        let program = claude_adapter_program(&host);
        assert_eq!(program.program, "/node");
        let [script] = &program.args[..] else {
            panic!("{:?}", program.args);
        };
        script.clone()
    }

    #[test]
    fn the_adapter_is_the_one_of_the_cli_that_runs() {
        let bundle = tempfile::tempdir().unwrap();
        let place = |parts: &[&str]| path::join(&[&[bundle.path().to_str().unwrap()], parts].concat());
        let assets = place(&[]);
        let source = place(&["packages", "agents", "src", "claude-sdk-adapter.ts"]);
        assert_eq!(adapter(&assets, &place(&["packages", "cli", "src", "main.ts"])), source);
        let built = place(&["packages", "agents", "dist", "claude-sdk-adapter.js"]);
        assert_eq!(adapter(&assets, &place(&["packages", "cli", "dist", "main.js"])), built);
        let bundled = place(&["claude-sdk-adapter.mjs"]);
        std::fs::write(&bundled, "").unwrap();
        assert_eq!(adapter(&assets, &place(&["orrery-daemon.mjs"])), bundled);
    }
}
