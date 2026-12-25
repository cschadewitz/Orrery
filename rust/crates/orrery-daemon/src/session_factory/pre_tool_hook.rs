//! An opted-in agent's session, with Orrery's pre-tool hook (#704, #705): prepared before the agent
//! starts, decided once it says who it is, and the session refused wherever it cannot be put in force.

use std::cell::OnceCell;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_acp::claude_mode::ClaudeModePin;
use orrery_base::node_path::{join, resolve};
use orrery_base::{
    AbortController, AbortSignal, LocalBoxFuture, Logger, OrreryError, Promise, Result, describe_error, finish, json,
    process_env, spawn,
};
use orrery_contracts::agents::{
    AgentSession, HookTelemetrySource, OpenSession, OpenSessionOptions, RelayMcpServers, SessionLayer,
};
use orrery_guards::hook_telemetry::sweep_hook_telemetry_spools;
use orrery_guards::host_ipc_inventory::{
    HostIpcInventory, HostIpcInventoryOptions, host_ipc_caveat, host_ipc_inventory,
};
use orrery_guards::native_tool_hook_session::{
    CLAUDE_ADAPTER_NAMES, NativeToolHookChecks, NativeToolHookSession, NativeToolHookSessionOptions,
    NativeToolHookStatus,
};
use orrery_guards::own_memory::OwnMemoryLaunch;
use orrery_mcp::offered_orrery_memory_tools;
use orrery_mcp::peer_tools_mcp::offered_orrery_peer_tools;
use orrery_model::AgentDiagnosticsToolCalls;
use orrery_model::secrets::literal_env;
use orrery_store_format::store_format_carryover::HOOK_SESSION_DIR;

use super::{OrrerySessions, not_supported, recorded};

/// What every hooked session logs when it opens. No agent is guard-qualified (the support matrix gives
/// every one tier none), and the checks Orrery makes are made when the session opens.
pub const NATIVE_TOOL_HOOK_EXPERIMENTAL: &str = "nativeToolHook: experimental is not guard-qualified: Orrery checked \
     the agent's runtime and hook when this session opened, not afterwards, and the calls outside the hook are listed \
     in docs/agent-hook-coverage.md";

type Variables = IndexMap<String, String>;

/// Looks for host communication endpoints with the environment an agent is started with, until the
/// signal aborts.
pub type IpcInventory = Rc<dyn Fn(Variables, AbortSignal) -> LocalBoxFuture<'static, Result<HostIpcInventory>>>;

/// How the hook is installed.
#[derive(Clone)]
pub struct HookInstall {
    /// The daemon's own program, which is the hook too; `None` when it does not know where it is.
    pub program: Option<String>,
    pub checks: NativeToolHookChecks,
    /// Potential host communication endpoints, for the Codex IPC caveat.
    pub ipc_inventory: IpcInventory,
}

impl Default for HookInstall {
    fn default() -> Self {
        HookInstall {
            program: orrery_sys::process::exec_path().map(str::to_owned),
            checks: NativeToolHookChecks::default(),
            ipc_inventory: Rc::new(|env, signal| {
                Box::pin(async move {
                    let options = HostIpcInventoryOptions {
                        signal: Some(signal),
                        ..HostIpcInventoryOptions::default()
                    };
                    Ok(host_ipc_inventory(|name| env.get(name).cloned(), options).await)
                })
            }),
        }
    }
}

impl OrrerySessions {
    /// Left out of every store copy (backups, carryover, conversion): see [`HOOK_SESSION_DIR`].
    fn hook_session_dir(&self) -> String {
        let store = resolve(&[&self.layout.config_dir, &self.layout.store_dir]);
        join(&[&store, HOOK_SESSION_DIR])
    }

    /// Telemetry spools a stopped process left behind (#1000) are discarded, never ingested, once, before
    /// the first hooked session.
    pub(super) async fn sweep(&self) {
        let sweep = || async {
            drop(sweep_hook_telemetry_spools(&self.hook_session_dir(), &self.protected_paths, None).await);
        };
        self.swept.get_or_init(sweep).await;
    }

    pub(super) async fn open_hooked(
        &self,
        options: OpenSessionOptions,
        memory: Option<OwnMemoryLaunch>,
        cancelled: Option<AbortSignal>,
    ) -> Result<Rc<dyn AgentSession>> {
        let Some(program) = self.hook.program.clone() else {
            return Err(not_supported(
                &options.agent,
                "has nativeToolHook: experimental, but Orrery could not tell where its own program is, so Orrery cannot \
                 check its tool calls. Orrery refuses the session rather than run it unguarded; remove nativeToolHook \
                 to run it without the hook.",
            ));
        };
        let mut options = self.bound(options, memory.as_ref());
        let agent = &options.agent;
        let mut agent_env: Variables = process_env().into_iter().collect();
        agent_env.extend(literal_env(&agent.env));
        agent_env.extend(options.env.clone().unwrap_or_default());
        let servers = options.local_mcp_servers.as_deref().unwrap_or_default();
        let memory_tools = offered_orrery_memory_tools(servers);
        let tool_calls = agent.diagnostics.as_ref().map(|diagnostics| diagnostics.tool_calls);
        let installed = NativeToolHookSession::new(NativeToolHookSessionOptions {
            agent_id: agent.id.clone(),
            permissions: agent.permissions.clone(),
            permission_files: self.permission_files.clone(),
            workspace_cwd: options.cwd.clone(),
            additional_directories: options.additional_directories.clone().unwrap_or_default(),
            protected_paths: Some(self.protected_paths.clone()),
            memory_tools: memory_tools.clone(),
            peer_tools: offered_orrery_peer_tools(servers),
            context_dir: self.hook_session_dir(),
            runtime: program,
            // A cancelled run stops the hook's admission checks too.
            signal: cancelled,
            codex_config: agent_env.get("CODEX_CONFIG").cloned(),
            keep_tool_call_telemetry: tool_calls == Some(AgentDiagnosticsToolCalls::Keep),
            checks: self.hook.checks.clone(),
        });
        let mode_pin = ClaudeModePin::new();
        let meta = self.session_meta(agent, memory.as_ref(), Some(installed.session_meta()))?;
        options.session_meta = Some(mode_pin.session_meta(meta));
        // Claude Code would start its MCP servers itself, before Orrery has admitted the runtime it runs,
        // and would hold their secrets; Orrery runs them instead and serves them over ACP. Codex keeps its
        // servers: its runtime is admitted before `session/new` hands them over.
        options.relay_mcp_servers = Some(RelayMcpServers::When(Rc::new(|agent| {
            agent.is_some_and(|agent| CLAUDE_ADAPTER_NAMES.contains(&agent.name.as_str()))
        })));
        // Orrery's own memory tools (#1398, #1401) in the model's tool list from the start: Claude Code
        // otherwise defers MCP tools behind its ToolSearch tool, a call Orrery's default policy would ask a
        // person about before the model could even see what the memory tools take.
        if !memory_tools.is_empty() {
            let env = options.env.get_or_insert_default();
            env.insert("ENABLE_TOOL_SEARCH".to_owned(), "false".to_owned());
        }
        let opening = Opening {
            open: self.guarded.clone(),
            installed,
            agent_env,
            ipc_inventory: self.hook.ipc_inventory.clone(),
        };
        // Whatever becomes of the caller, the context file goes with the session.
        let session = finish(opening.admitted(options)).await?;
        Ok(recorded(mode_pin.guard(session).await?, memory.as_ref()))
    }
}

/// One hooked session on its way.
struct Opening {
    open: OpenSession,
    installed: NativeToolHookSession,
    /// The environment the agent is started with.
    agent_env: Variables,
    ipc_inventory: IpcInventory,
}

impl Opening {
    async fn admitted(self, options: OpenSessionOptions) -> Result<Rc<dyn AgentSession>> {
        let installed = self.installed.clone();
        let opened = self.open(options).await;
        if opened.is_err() {
            installed.cleanup().await?;
        }
        opened
    }

    async fn open(self, mut options: OpenSessionOptions) -> Result<Rc<dyn AgentSession>> {
        let Opening {
            open,
            installed,
            agent_env,
            ipc_inventory,
        } = self;
        let hook_env = installed.prepare().await?;
        options.env.get_or_insert_default().extend(hook_env);
        // Orrery's host services wait for this: settled once the session's runtime is admitted, and failed,
        // so that each held request is refused, on every way the open fails.
        let (admission, admit) = Promise::with_resolver();
        options.admission = Some(admission);
        let agent_id = options.agent.id.clone();
        let logger = options.logger.clone();
        let refuse = |error: OrreryError| {
            admit.resolve(Err(error.clone()));
            error
        };
        let session = open(options).await.map_err(refuse)?;
        // The session has started but has no work yet: the Claude Code it runs must be verified.
        if let Err(error) = installed.verify_runtime().await {
            let error = refuse(error);
            drop(session.close().await);
            return Err(error);
        }
        admit.resolve(Ok(()));
        // Said on every hooked session: the hook is an experimental, unqualified layer (#704 review).
        if let Some(logger) = &logger {
            logger.warn(NATIVE_TOOL_HOOK_EXPERIMENTAL, json!({ "agent": agent_id }));
        }
        let cleanup = Rc::new(Cleanup {
            installed: installed.clone(),
            running: OnceCell::new(),
        });
        let (closed, cleaning) = (session.closed(), cleanup.clone());
        let (agent, told) = (agent_id.clone(), logger.clone());
        spawn(async move {
            closed.await;
            if let (Err(error), Some(logger)) = (cleaning.run().await, told) {
                let fields = json!({ "agent": agent, "error": describe_error(&error) });
                logger.error("a session's pre-tool hook could not be taken away", fields);
            }
        });
        if installed.status() == NativeToolHookStatus::Codex
            && let Some(logger) = logger
        {
            say_ipc_caveat(&session, ipc_inventory, agent_env, agent_id, logger);
        }
        // The engine drains it while the session runs (#1000); `cleanup` reads it a last time.
        let telemetry = installed.telemetry();
        Ok(Rc::new(Hooked {
            session,
            telemetry: telemetry.map(|spool| Rc::new(spool) as Rc<dyn HookTelemetrySource>),
            cleanup,
        }))
    }
}

/// The hook's files go once, when the session ends or is closed. The two come together, and a close that
/// only found the files taken by the other would return while they are still there.
struct Cleanup {
    installed: NativeToolHookSession,
    running: OnceCell<Promise<Result<()>>>,
}

impl Cleanup {
    async fn run(&self) -> Result<()> {
        let running = self.running.get_or_init(|| {
            let installed = self.installed.clone();
            Promise::spawn(async move { installed.cleanup().await })
        });
        running.clone().await
    }
}

/// The Codex IPC caveat (#1026): potential host communication endpoints, observed from the daemon once
/// the session's cleanup is in place. Off the open's path: nothing waits on it, it stops at its own
/// deadline or when the session ends, and a failure is an incomplete result. Only where the warning has
/// somewhere to go; it grants and takes away nothing.
fn say_ipc_caveat(
    session: &Rc<dyn AgentSession>,
    inventory: IpcInventory,
    agent_env: Variables,
    agent_id: String,
    logger: Rc<dyn Logger>,
) {
    let ended = AbortController::new();
    let looking = inventory(agent_env, ended.signal());
    let closed = session.closed();
    spawn(async move {
        closed.await;
        ended.abort_default();
    });
    spawn(async move {
        let inventory = looking.await.unwrap_or_else(|error| HostIpcInventory {
            endpoints: Vec::new(),
            pipes_searched: Vec::new(),
            incomplete: vec![format!("the inventory failed ({})", error.message())],
        });
        let fields = json!({
            "agent": agent_id,
            "ipcEndpoints": inventory.endpoints.len(),
            "ipcIncomplete": inventory.incomplete.len(),
        });
        logger.warn(&host_ipc_caveat(&inventory), fields);
    });
}

/// A session with the hook in force, whose files go when it closes.
struct Hooked {
    session: Rc<dyn AgentSession>,
    cleanup: Rc<Cleanup>,
    telemetry: Option<Rc<dyn HookTelemetrySource>>,
}

#[async_trait(?Send)]
impl SessionLayer for Hooked {
    fn inner(&self) -> &Rc<dyn AgentSession> {
        &self.session
    }
    fn hook_telemetry(&self) -> Option<Rc<dyn HookTelemetrySource>> {
        self.telemetry.clone()
    }
    async fn close(&self) -> Result<()> {
        let closed = self.session.close().await;
        // What stays behind is told where the session ended, and is no fault of the work it did.
        drop(self.cleanup.run().await);
        closed
    }
}
